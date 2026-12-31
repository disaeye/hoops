// 投篮出手与犯规结算：出手风阻/干扰计算、助攻窗口、造犯规与球体释放。

use crate::canonical_le_bytes::quantize_mm;
use crate::engine::SimulationEngine;
use crate::execution_hooks;
use crate::model::{PnrAuditEvent, ShotAuditSample, BALL_RADIUS_M};
use crate::physics::shot::ShotBasket;
use crate::resolve::{
    apply_badges_for_hook, compute_shot_probabilities, sample_intended_shot_outcome,
    weak_hand_finish, ShotEvalInputs, ShotForm, ShotRngContext,
};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{compute_shot_clock_reset, ShotClockScenario};
use crate::{config_ir::*, enums::*, events::*, state::*, tunables::*};

/// Referee miss probability for a borderline three-point line call.
/// `referee_base_error_rate` controls overall uncertainty; a positive
/// `home_whistle_bias` makes ambiguous outcomes more likely to favor the home team.
fn borderline_three_call_error_probability(
    tunables: &EngineTunables,
    attacking_side: CommandSide,
    actual_is_three: bool,
) -> f64 {
    let base = tunables.referee.referee_base_error_rate.clamp(0.0, 1.0);
    // Flipping a true three to two favors the defense; flipping a true two to
    // three favors the offense. Apply home bias according to which side benefits.
    let error_favors_home = if actual_is_three {
        attacking_side == CommandSide::Away
    } else {
        attacking_side == CommandSide::Home
    };
    let bias = tunables.referee.home_whistle_bias.clamp(-1.0, 1.0);
    (base + if error_favors_home { bias } else { -bias }).clamp(0.0, 1.0)
}

impl SimulationEngine {
    /// Assist crediting windows (NBA Rule 13 §V-a: a pass that leads directly
    /// to a field goal; the scorer may take up to 2 physical dribbles). The receiver
    /// may take up to `ASSIST_MAX_DRIBBLES` physical dribble bounces after the catch,
    /// and must release within `ASSIST_MAX_PASS_AGE_TICKS` (2.5s at 10Hz) of the catch.
    pub(in crate::engine) const ASSIST_MAX_DRIBBLES: u8 = 2;
    pub(in crate::engine) const ASSIST_MAX_PASS_AGE_TICKS: u32 = 25;

    /// The passer to credit for an assist on a released shot, if any.
    pub(in crate::engine) fn assist_candidate(
        owner_r: u8,
        last_passer_r: Option<u8>,
        dribbles_since_catch: u8,
        pass_age_ticks: u32,
        off_idx: usize,
    ) -> Option<u8> {
        match last_passer_r {
            Some(pr)
                if pr != owner_r
                    && ((pr as usize) / 15) == off_idx
                    && dribbles_since_catch <= Self::ASSIST_MAX_DRIBBLES
                    && pass_age_ticks <= Self::ASSIST_MAX_PASS_AGE_TICKS =>
            {
                Some(pr)
            }
            _ => None,
        }
    }

    pub(in crate::engine) fn shot_assist_quality(
        &self,
        off_idx: usize,
        catch_and_shoot: bool,
    ) -> f64 {
        if !catch_and_shoot
            || self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick)
                > 14
        {
            return 0.0;
        }
        let Some(passer) = self
            .state
            .ball
            .last_passer_roster_idx
            .filter(|&r| usize::from(r) / 15 == off_idx)
        else {
            return 0.0;
        };
        let snap = &self.teams[off_idx].players[usize::from(passer) % 15];
        let dimer = apply_badges_for_hook(1.0, 3, &snap.badge_indices, &self.badges) - 1.0;
        dimer * self.state.team_states[off_idx].on_court_chemistry
    }

    /// Rip-Through / 活球下手抢断打手判罚：按普通防守犯规（FOUL_REACH_COMMON）停表，进攻方保留球权
    pub(in crate::engine) fn open_rip_through_foul(
        &mut self,
        off_idx: usize,
        owner_r: u8,
        defender_r: u8,
        ox: f64,
        oy: f64,
    ) {
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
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
        self.state.oob_spot_xy = [ox, oy];
        self.state.oob_is_endline = false;
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: def_side,
            offender_roster_idx: defender_r,
            victim_roster_idx: Some(owner_r),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oy),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
    }

    /// 前摇期间投篮人腾空后，贴地防守人进入其解析落地点圆柱体即构成着陆区侵犯（NBA Rule 12B §VI / FIBA Art. 33.7）
    /// 返回 `true` 表示已开启判罚窗口，本拍决策终止
    pub(in crate::engine) fn landing_zone_foul_during_windup(
        &mut self,
        off_idx: usize,
        shooter_r: u8,
    ) -> Result<bool, RngBudgetExceeded> {
        if self.state.shot_lifecycle.phase == ShotPhase::GroundPrep {
            return Ok(false);
        }
        let def_idx = 1 - off_idx;
        let shooter = &self.state.players[usize::from(shooter_r)];
        if shooter.z_m <= 0.05 && shooter.vz_m_s <= 0.05 {
            return Ok(false);
        }
        let landing = crate::physics::projectile::landing_spot(
            [shooter.x_m, shooter.y_m, shooter.z_m],
            [shooter.vx_m_s, shooter.vy_m_s, shooter.vz_m_s],
            crate::model::GRAVITY_M_S2,
        );
        let shooter_radius = self.teams[off_idx].players[usize::from(shooter_r) % 15]
            .physical
            .collision_radius_m();
        let speed_sq = shooter.vx_m_s * shooter.vx_m_s + shooter.vy_m_s * shooter.vy_m_s;
        let mut intruder = None;
        for &roster in &self.state.team_states[def_idx].active_lineup_slots {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(roster)];
            let combined = shooter_radius
                + self.teams[def_idx].players[usize::from(roster) % 15]
                    .physical
                    .collision_radius_m();
            // 投篮人明显主动跳向防守人时属进攻方责任，不判侵犯
            let sep_d =
                libm::hypot(defender.x_m - shooter.x_m, defender.y_m - shooter.y_m).max(0.05);
            let toward = ((defender.x_m - shooter.x_m) * shooter.vx_m_s
                + (defender.y_m - shooter.y_m) * shooter.vy_m_s)
                / sep_d;
            let shooter_jumping_into = speed_sq > 0.36 && toward / libm::sqrt(speed_sq) > 0.35;
            if crate::physics::projectile::landing_zone_intrusion(
                landing,
                [defender.x_m, defender.y_m],
                defender.z_m <= 0.05 && defender.vz_m_s <= 0.05,
                combined,
                shooter_jumping_into,
            )
            .is_some()
            {
                intruder = Some(roster);
                break;
            }
        }
        let Some(offender_r) = intruder else {
            return Ok(false);
        };
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let (ox, oy) = (shooter.x_m, shooter.y_m);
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
        self.state.oob_spot_xy = [ox, oy];
        self.state.oob_is_endline = false;
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_BLOCKING,
            offending_side: def_side,
            offender_roster_idx: offender_r,
            victim_roster_idx: Some(shooter_r),
            points_if_made: 0,
            ft_count: 0,
            is_shooting_foul: false,
            in_shooting_motion_before_whistle: false,
            foul_occurred_after_shooting_motion_started: false,
            whistle_after_shooting_motion_started: false,
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oy),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn release_field_goal(
        &mut self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        nearest_def_slot: u8,
        nearest_def_r: u8,
        min_def_d: f64,
        is_catch_and_shoot: bool,
        windup_deferred_foul: Option<DeferredShotFoul>,
        takeoff_snapshot: Option<crate::TakeoffKinematicsSnapshot>,
        initiated_off_screen: bool,
    ) -> Result<(), RngBudgetExceeded> {
        {
            let shooter = &mut self.state.players[usize::from(owner_r)];
            crate::engine::frames::register_gather(
                &mut shooter.footwork,
                shooter.x_m,
                shooter.y_m,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
        }
        let def_idx = 1 - off_idx;
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rank = usize::from(owner_r) % 15;
        let cid = canonical_actor_id(self.canonical_team_ids[off_idx], rank);
        let shooter_snap = &self.teams[off_idx].players[rank];
        let def_snap = &self.teams[def_idx].players[usize::from(nearest_def_r) % 15];
        let owner = &self.state.players[usize::from(owner_r)];
        let (ox, oy) = (owner.x_m, owner.y_m);
        let dist_rim = self.geom.dist_to_rim(ox, oy, attack_dir);
        let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
        let zone = self.geom.shot_zone(ox, oy, attack_dir);
        let in_backcourt_phase = !self.state.ball_in_frontcourt || ox * attack_dir < 0.9;
        let def_vert_attr = f64::from(def_snap.attributes[AttrIdx::Vertical]);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let form = crate::engine::shot_forms::field_goal_form(
            shooter_snap,
            owner,
            &self.geom,
            attack_dir,
            owner.z_m,
            is_catch_and_shoot,
        );
        let release =
            crate::engine::shot_forms::field_goal_release(shooter_snap, owner, rim_xy, form);
        let z0 = release[2];
        let mut contest = [0.0_f64; 2];
        for &roster in &self.state.team_states[def_idx].active_lineup_slots {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(roster)];
            let snap = &self.teams[def_idx].players[usize::from(roster) % 15];
            let hand_z = defender_contest_hand_z_m(
                snap.physical.standing_reach_cm,
                defender.z_m,
                defender.action_state == PlayerActionState::ContestJump,
            );
            let mut pressure = shot_contest_3d(
                (ox - defender.x_m, oy - defender.y_m),
                z0,
                hand_z,
                defender.facing_rad,
            );
            if self.shot_kinematics.is_some() {
                let assess = crate::resolve::assess_defender_contest_kinematics(
                    (defender.x_m, defender.y_m),
                    (defender.vx_m_s, defender.vy_m_s),
                    defender.facing_rad,
                    defender.z_m,
                    defender.vz_m_s,
                    (ox, oy),
                );
                pressure *= assess.contest_scale;
            }
            let pressure = apply_badges_for_hook(
                pressure,
                if dist_rim <= 3.0 { 5 } else { 4 },
                &snap.badge_indices,
                &self.badges,
            );
            if pressure > contest[0] {
                contest = [pressure, contest[0]];
            } else if pressure > contest[1] {
                contest[1] = pressure;
            }
        }
        let c_geom = (contest[0]
            + if dist_rim <= 3.0 {
                contest[1] * 0.35
            } else {
                0.0
            })
        .min(1.0);
        let mut shot_inp = ShotEvalInputs {
            clutch: self.state.quarter >= 4
                && self.state.game_clock_ds <= self.tunables.decision.wp_mode_max_game_clock_ds
                && self.state.team_states[off_idx]
                    .score_on_court
                    .abs_diff(self.state.team_states[def_idx].score_on_court)
                    <= u16::from(self.tunables.decision.wp_mode_max_abs_score_diff),
            assist_quality: self.shot_assist_quality(off_idx, is_catch_and_shoot),
            form,
            weak_hand_finish: weak_hand_finish(shooter_snap.physical.dominant_hand, oy, attack_dir),
            zone,
            is_three,
            dist_to_rim_m: dist_rim,
            is_catch_and_shoot,
            c_geom,
            backboard_angle_factor: if form == ShotForm::Dunk {
                0.0
            } else {
                self.geom
                    .backboard_angle_factor(ox, oy, attack_dir, is_three)
            },
            fatigue_penalty: player_fatigue(owner, &self.tunables),
            rhythm_score: owner.rhythm_score + self.state.team_states[off_idx].team_momentum * 0.25,
            // 前摇期间已判定投篮犯规时，本次出手按犯规结算（Art. 15.1.5 / OBRI 15-7）。
            release_foul: windup_deferred_foul.is_some(),
            allow_release_block: can_release_block(zone, min_def_d, c_geom),
            imbalance_logit_pen: match (takeoff_snapshot, self.shot_kinematics.as_ref()) {
                (Some(snap), Some(skc)) => {
                    crate::resolve::compute_imbalance_logit_pen(snap, form, is_catch_and_shoot, skc)
                }
                _ => 0.0,
            },
        };
        let shot_probs = compute_shot_probabilities(
            shooter_snap,
            &self.tunables,
            &self.badges,
            shot_inp,
            f64::from(def_snap.attributes[AttrIdx::InteriorDefense]),
            f64::from(def_snap.attributes[AttrIdx::Block]),
        );
        self.state.players[usize::from(owner_r)]
            .footwork
            .release_tick = Some(self.state.sim_tick);
        {
            // Check shooting foul BEFORE sampling ShotOutcome (uses ContactAndFoulRoll budget = 64).
            // Use the physical probability directly without artificial multipliers; perimeter jumpers
            // only draw shooting fouls on genuine close-range physical intrusion.
            let nearest_def_state = &self.state.players[usize::from(nearest_def_r)];
            let vert_intrusion = crate::engine::l2_rules::contact_rules::defender_verticality_intrusion(
                (ox, oy),
                (nearest_def_state.x_m, nearest_def_state.y_m),
                (nearest_def_state.vx_m_s, nearest_def_state.vy_m_s),
                nearest_def_state.z_m,
                nearest_def_state.vz_m_s,
                nearest_def_state.action_state,
            );
            // 垂直起跳原则：< 1.3m 近距离贴防优先体现为投篮干扰，仅在手臂/躯干非法侵占圆柱体时吹罚投篮犯规
            let p_foul = ((shot_probs.p_and1 + shot_probs.p_foul_miss)
                * (1.45 + 0.65 * vert_intrusion))
                .clamp(0.0, 0.46);
            let foul_contact_possible = vert_intrusion > 0.05
                && if zone <= 1 {
                    min_def_d < 1.40 && c_geom > 0.16
                } else {
                    min_def_d < 1.15 && c_geom > 0.30
                };
            if foul_contact_possible && p_foul > 0.001 && windup_deferred_foul.is_none() {
                let u_foul = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_foul < p_foul {
                    shot_inp.release_foul = true;
                }
            }

            let (outcome, _) = sample_intended_shot_outcome(
                ShotRngContext {
                    philox_key: self.philox_key,
                    possession_id: self.state.possession_id,
                    possession_tick: self.state.possession_tick,
                    counters: &mut self.state.rng_sample_counters.0,
                    canonical_actor_id: cid,
                },
                shot_probs,
                &self.tunables,
                shot_inp,
            )?;

            let shot_id = self.state.next_shot_id;
            self.state.next_shot_id += 1;
            let mut called_three = is_three;
            if self.ruleset.challenges.mode == 2 {
                let rim = self.geom.rim_xy(attack_dir);
                let dx = ox - rim.0;
                let dy = oy - rim.1;
                let radial = libm::hypot(dx, dy);
                if radial > 0.0 {
                    let toward_rim = self.geom.is_three_pointer(
                        ox - 0.08 * dx / radial,
                        oy - 0.08 * dy / radial,
                        attack_dir,
                    );
                    let away_from_rim = self.geom.is_three_pointer(
                        ox + 0.08 * dx / radial,
                        oy + 0.08 * dy / radial,
                        attack_dir,
                    );
                    if toward_rim != away_from_rim {
                        let noise = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            cid,
                            RngPurpose::RefereeNoise,
                        )?;
                        let error_probability = borderline_three_call_error_probability(
                            &self.tunables,
                            off_side,
                            is_three,
                        );
                        if noise < error_probability {
                            called_three = !is_three;
                        }
                    }
                }
            }
            let shot_val = if called_three { 3 } else { 2 };
            let (rx_mm, _) = quantize_mm(ox).unwrap_or((0, true));
            let (ry_mm, _) = quantize_mm(oy).unwrap_or((0, true));
            let def_dist_mm = (min_def_d * 1000.0).round().clamp(0.0, 65535.0) as u16;
            let c_centi = (c_geom * 100.0).round().clamp(0.0, 65535.0) as u16;

            let dribbles_since_catch =
                self.state.players[usize::from(owner_r)].dribbles_since_catch;
            let pass_age_ticks = self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick);
            let assist_roster_idx = Self::assist_candidate(
                owner_r,
                self.state.ball.last_passer_roster_idx,
                dribbles_since_catch,
                pass_age_ticks,
                off_idx,
            );

            self.push_event(GameRecordEventPayload::ShotReleased {
                shot_id,
                shooter_roster_idx: owner_r,
                shot_value: shot_val,
                release_zone: zone,
                defender_slot: nearest_def_slot,
                nearest_def_dist_mm: def_dist_mm,
                c_geom_centi: c_centi,
                release_x_mm: rx_mm,
                release_y_mm: ry_mm,
            });

            self.pending_audit.shots.push(ShotAuditSample {
                tick: self.state.sim_tick,
                shooter_slot: owner_slot,
                is_three,
                c_geom,
                dist_to_rim_m: dist_rim,
                outcome,
                is_rim_or_close: zone == 0,
            });

            // Immediate release block (never if release_foul) -> LiveBall -> ReboundScramble
            if outcome == IntendedOutcomeClass::Blocked {
                self.push_event(GameRecordEventPayload::ShotResolved {
                    shot_id,
                    shooter_roster_idx: owner_r,
                    scorer_team: 0xFF,
                    points_awarded: 0,
                    outcome_class: IntendedOutcomeClass::Blocked as u8,
                    rim_touched: 0,
                    backboard_contact: BackboardContact::None as u8,
                    is_blocked: 1,
                    blocker_roster_idx: nearest_def_r,
                    is_goaltend: 0,
                    assist_roster_idx: 0xFF,
                    foul_on_shot: 0,
                    telemetry: ShotTelemetryPublic {
                        release_tick: self.state.sim_tick,
                        release_game_clock_ds: self.state.game_clock_ds,
                        whistle_game_clock_ds: 0xFFFF,
                        whistle_tick: 0xFFFF_FFFF,
                        flight_resolved_tick: self.state.sim_tick,
                        basket_scored_tick: 0xFFFF_FFFF,
                    },
                });
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.state.ball.last_passer_roster_idx = None;
                self.state.ball.position_m = [ox, oy, z0];
                self.state.ball.velocity_m_s =
                    [attack_dir * 1.5, if oy >= 0.0 { 4.4 } else { -4.4 }, 2.0];
                self.state.ball_fx_flags |= 0x04;
                self.state.ball_fx_timer_ds = 5;
                if nearest_def_r != ROSTER_IDX_NONE {
                    self.state.players[nearest_def_r as usize].action_state =
                        PlayerActionState::ContestJump;
                    self.state.players[nearest_def_r as usize].action_timer_ds = 5;
                }
                self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                    prior_offense: off_side,
                });
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.scramble_ticks = 0;
                self.interrupt_harnesses_on_world_event(
                    crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                        | crate::engine::l3_cognition::harness::abort_flags::SHOT_RELEASED,
                );
                return Ok(());
            }

            // Wake off-ball attackers & defenders on actual shot release
            self.interrupt_harnesses_on_world_event(
                crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                    | crate::engine::l3_cognition::harness::abort_flags::SHOT_RELEASED,
            );

            let has_custom_ref = self.decision_router.has_custom_referee_provider();
            let ref_release_foul = if windup_deferred_foul.is_none()
                && nearest_def_r != ROSTER_IDX_NONE
                && (shot_inp.release_foul || (has_custom_ref && min_def_d < 1.85))
            {
                let view_conf = self.compute_referee_view_confidence(ox, oy);
                let intensity = if shot_inp.release_foul {
                    0.75
                } else {
                    (1.0 - (min_def_d / 1.85)).clamp(0.15, 0.70)
                };
                let gz_ev = crate::engine::referee_decision::GrayZoneContactEvent::new(
                    self.state.sim_tick,
                    &self.referee_profile,
                    crate::engine::referee_decision::GrayZoneKind::ShootingContact,
                    owner_r,
                    nearest_def_r,
                    intensity,
                    view_conf,
                    def_idx,
                );
                let verdict = self.adjudicate_gray_zone(&gz_ev);
                if has_custom_ref {
                    verdict == crate::engine::referee_decision::RefereeVerdict::ShootingFoul
                } else {
                    shot_inp.release_foul
                }
            } else {
                shot_inp.release_foul
            };

            let deferred_foul_call = if let Some(mut windup_foul) = windup_deferred_foul {
                // 前摇期已判投篮犯规：分值在离手时确定，罚球数在飞行结算时确定。
                windup_foul.call.points_if_made = shot_val;
                windup_foul.call.ft_count = shot_val;
                Some(windup_foul)
            } else if ref_release_foul {
                self.state.game_clock_running = false;
                self.state.shot_clock_running = false;
                Some(DeferredShotFoul {
                    call: RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_SHOOTING,
                        offending_side: off_side.opponent(),
                        offender_roster_idx: nearest_def_r,
                        victim_roster_idx: Some(owner_r),
                        points_if_made: shot_val,
                        ft_count: shot_val,
                        is_shooting_foul: true,
                        in_shooting_motion_before_whistle: true,
                        foul_occurred_after_shooting_motion_started: true,
                        whistle_after_shooting_motion_started: true,
                        ball_in_frontcourt_at_call: true,
                        interruption_spot: InboundSpot::FrontcourtSideline28ft,
                        stoppage_sideline_side: CourtSideLine::from_y_m(oy),
                        restart_shot_clock_ds: Some(self.ruleset.clocks.reset_shot_clock_ds),
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    },
                    whistle_tick: self.state.sim_tick,
                    whistle_game_clock_ds: self.state.game_clock_ds,
                })
            } else {
                None
            };

            // All forms still use swept ball, board, rim and hand-contact resolution.
            let basket = ShotBasket {
                rim_xy,
                rim_z: self.geom.rim_height_m,
                attack_dir,
            };
            let rim_miss_u = if outcome == IntendedOutcomeClass::RimOut {
                sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    cid,
                    RngPurpose::ReboundBounce,
                )?
            } else {
                0.0
            };
            self.state.ball.position_m = release;
            self.state.ball.velocity_m_s =
                basket.launch_field_goal_with_miss_u(release, outcome, form, rim_miss_u);
            self.state.ball.ball_state = BallState::ShotFlight;
            self.state.ball.owner_slot = None;
            self.state.ball.rim_touched_this_shot = false;
            self.state.ball.backboard_contact_this_shot = BackboardContact::None;
            self.state.shot_sub_stage = 0;
            self.state.shot_stage_ticks = 0;
            self.state.shot_gc_expired_pending = false;
            self.state.ball.shot_ctx = Some(ShotContext {
                shot_id,
                shooter_roster_idx: owner_r,
                assist_roster_idx,
                blocker_roster_idx: None,
                shot_value: shot_val,
                ground_truth_is_three_pointer: is_three,
                release_zone: zone,
                release_x_mm: rx_mm,
                release_y_mm: ry_mm,
                intended_outcome: outcome,
                release_tick: self.state.sim_tick,
                release_game_clock_ds: self.state.game_clock_ds,
                whistle_tick: deferred_foul_call.as_ref().map(|df| df.whistle_tick),
                whistle_game_clock_ds: deferred_foul_call
                    .as_ref()
                    .map(|df| df.whistle_game_clock_ds),
                deferred_foul_call,
                flight_resolved_tick: None,
                basket_scored_tick: None,
                rim_touched: false,
                backboard_contact: BackboardContact::None,
                released_before_shot_clock_zero: true,
            });
            self.state.game_phase = GamePhase::ShotInFlight;
            self.state.players[owner_r as usize].facing_rad =
                libm::atan2(rim_xy.1 - oy, rim_xy.0 - ox);
            self.state.players[owner_r as usize].action_state = shot_action_for(form);
            self.state.players[owner_r as usize].action_timer_ds = 5;
            if self.state.players[owner_r as usize].z_m <= 0.01 {
                self.state.players[owner_r as usize].vz_m_s =
                    crate::engine::shot_forms::shot_takeoff(
                        &self.teams[off_idx].players[rank],
                        form,
                    );
            }
            let def_under_rim_cylinder = nearest_def_r != ROSTER_IDX_NONE && {
                let dp = &self.state.players[nearest_def_r as usize];
                dp.z_m <= 0.01 && libm::hypot(dp.x_m - rim_xy.0, dp.y_m - rim_xy.1) < 0.72
            };
            if min_def_d <= 2.15
                && nearest_def_r != ROSTER_IDX_NONE
                && !def_under_rim_cylinder
                && self.choose_contest(def_idx, nearest_def_r, execution_hooks::ShotCue::Released)
            {
                let dp = &mut self.state.players[nearest_def_r as usize];
                dp.action_state = PlayerActionState::ContestJump;
                dp.action_timer_ds = 5;
                dp.facing_rad = libm::atan2(oy - dp.y_m, ox - dp.x_m);
                if dp.z_m <= 0.01 {
                    dp.vz_m_s = defender_contest_takeoff(def_vert_attr);
                }
            }
            if !in_backcourt_phase
                && (initiated_off_screen
                    || self.state.play_screen_contact_ds[off_idx] >= 1
                    || self.state.screen_ready_ticks[off_idx] >= 1)
            {
                let cov = self.audit_defensive_coverage(def_idx);
                let pre_sw = self.consume_pre_switch_triggered(def_idx);
                self.pending_audit.pnr_events.push(PnrAuditEvent {
                    tick: self.state.sim_tick,
                    possession_id: self.state.possession_id,
                    offense_side: off_side,
                    coverage: cov,
                    handler_pullup_3: is_three && !is_catch_and_shoot,
                    passed_out_of_blitz: false,
                    roller_drew_help: false,
                    extra_pass_to_corner: false,
                    open_corner_3_attempt: is_three && c_geom < 0.25 && oy.abs() > 5.5,
                    handler_tov: false,
                    pre_switch_triggered: pre_sw,
                    big_forced_iso: false,
                });
            }
        }
        Ok(())
    }
}

/// Additional vertical hand extension (m) when a defender is actively in `ContestJump` (L2/L3 SSOT).
pub(in crate::engine) const CONTEST_JUMP_HAND_BONUS_M: f64 = 0.10;

/// L2/L3 SSOT defender contest hand height (m) from standing reach, vertical elevation, and jump state.
#[inline]
pub(in crate::engine) fn defender_contest_hand_z_m(
    standing_reach_cm: f64,
    z_m: f64,
    is_contest_jump: bool,
) -> f64 {
    standing_reach_cm * 0.01
        + z_m.max(0.0)
        + if is_contest_jump {
            CONTEST_JUMP_HAND_BONUS_M
        } else {
            0.0
        }
}

/// L2/L3 SSOT release-time block eligibility predicate by shot zone, nearest defender distance, and contest geometry.
#[inline]
pub(in crate::engine) fn can_release_block(zone: u8, min_def_d: f64, c_geom: f64) -> bool {
    if zone <= 1 {
        min_def_d <= 0.85 && c_geom >= 0.35
    } else {
        min_def_d <= 0.68 && c_geom >= 0.48
    }
}

/// L2/L3 SSOT defender contest vertical takeoff speed (m/s) from `Vertical` attribute (0..99).
#[inline]
pub(in crate::engine) fn defender_contest_takeoff(vert_attr: f64) -> f64 {
    let attr = vert_attr.round().clamp(0.0, 99.0) as u8;
    crate::world_physics::takeoff_vz_for_height_m(
        crate::world_physics::no_step_vert_m(attr) * 0.65,
    )
}

/// L2 SSOT 防守起跳封盖状态提交：仅在防守人双脚着地且无上升初速度时触发起跳并返回 `true`。
#[inline]
pub(in crate::engine) fn try_trigger_defender_contest_jump(
    dp: &mut crate::state::PlayerRuntimeState,
    def_vert_attr: f64,
) -> bool {
    if dp.z_m <= 0.02 && dp.vz_m_s <= 0.0 {
        dp.action_state = PlayerActionState::ContestJump;
        dp.action_timer_ds = dp.action_timer_ds.max(5);
        dp.vz_m_s = defender_contest_takeoff(def_vert_attr);
        true
    } else {
        false
    }
}

/// L2/L3 SSOT 球在空中飞行阶段的全力补防封盖起跳初速度（m/s，对应 `ShotCue::InFlight`，比出手瞬间干扰高 0.4 m/s）。
#[inline]
pub(in crate::engine) fn defender_flight_block_takeoff(vert_attr: f64) -> f64 {
    let attr = vert_attr.round().clamp(0.0, 99.0) as u8;
    crate::world_physics::takeoff_vz_for_height_m(
        crate::world_physics::no_step_vert_m(attr) * 0.85,
    )
}

pub(in crate::engine) fn shot_action_for(form: ShotForm) -> PlayerActionState {
    match form {
        ShotForm::Dunk => PlayerActionState::Dunk,
        ShotForm::Layup => PlayerActionState::Layup,
        ShotForm::Floater | ShotForm::Jumper => PlayerActionState::ShootJumper,
    }
}

pub(in crate::engine) fn shot_contest_3d(
    delta: (f64, f64),
    release_z: f64,
    hand_z: f64,
    facing: f64,
) -> f64 {
    let horizontal = libm::hypot(delta.0, delta.1);
    let distance = libm::hypot(horizontal, (release_z + BALL_RADIUS_M - hand_z).max(0.0));
    let alignment = if horizontal > 1.0e-6 {
        (delta.0 * libm::cos(facing) + delta.1 * libm::sin(facing)) / horizontal
    } else {
        1.0
    };
    (1.0 - distance / 2.6).max(0.0) * (0.35 + 0.65 * alignment.clamp(0.0, 1.0))
}

pub(in crate::engine) fn shot_windup_for(
    tunables: &EngineTunables,
    action: PlayerActionState,
    catch_and_shoot: bool,
) -> u8 {
    match action {
        PlayerActionState::Layup => tunables.physics.shot_windup_params[0] as u8,
        PlayerActionState::Dunk => tunables.physics.shot_windup_params[1] as u8,
        _ if catch_and_shoot => tunables
            .physics
            .shot_release_duration_ds
            .saturating_sub(1)
            .clamp(2, 3) as u8,
        _ => tunables
            .physics
            .shot_release_duration_ds
            .clamp(1, u16::from(u8::MAX)) as u8,
    }
}

#[cfg(test)]
mod p0_referee_tunable_tests {
    use super::{borderline_three_call_error_probability, EngineTunables};
    use crate::enums::CommandSide;

    #[test]
    fn referee_noise_probability_uses_error_rate_and_home_bias() {
        let mut tunables = EngineTunables::default();
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Home, true),
            0.08,
            "zero home bias uses the configured referee error rate"
        );
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Away, true),
            0.08
        );

        tunables.referee.referee_base_error_rate = 0.12;
        tunables.referee.home_whistle_bias = 0.03;
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Home, false) - 0.15)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Away, false) - 0.09)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Away, true) - 0.15)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Home, true) - 0.09)
                .abs()
                < f64::EPSILON
        );

        tunables.referee.referee_base_error_rate = 0.99;
        tunables.referee.home_whistle_bias = 0.99;
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Home, false),
            1.0
        );
        tunables.referee.referee_base_error_rate = 0.01;
        tunables.referee.home_whistle_bias = 0.99;
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Away, false),
            0.0
        );
    }
}

#[cfg(test)]
mod assist_candidate_tests {
    use super::SimulationEngine;

    #[test]
    fn assist_windows_credit_a_teammate_passer_within_both_limits() {
        let d = SimulationEngine::ASSIST_MAX_DRIBBLES;
        let a = SimulationEngine::ASSIST_MAX_PASS_AGE_TICKS;
        // Home offense (off_idx 0): passer 3, shooter 7, exactly on both limits.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d, a, 0),
            Some(3)
        );
        // One tick past either window loses the credit.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d + 1, a, 0),
            None
        );
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d, a + 1, 0),
            None
        );
        // No passer, the scorer himself, or an opponent is never credited.
        assert_eq!(SimulationEngine::assist_candidate(7, None, 0, 0, 0), None);
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(7), 0, 0, 0),
            None
        );
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(18), 0, 0, 0),
            None
        );
        // Away offense: roster ranks 15..=29 belong to the away block.
        assert_eq!(
            SimulationEngine::assist_candidate(22, Some(19), 1, 1, 1),
            Some(19)
        );
        assert_eq!(
            SimulationEngine::assist_candidate(22, Some(4), 1, 1, 1),
            None
        );
        // The windows stay NBA-plausible: up to 2 physical dribbles and a release
        // within a few seconds of the catch.
        assert!((1..=3).contains(&d), "dribble window {d} physical dribbles");
        assert!((15..=50).contains(&a), "pass-age window {a} ticks");
    }

    #[test]
    fn one_dribble_gather_finish_at_14_ticks_is_assisted_while_three_dribble_iso_is_not() {
        // 1 physical dribble + gather + 2 steps + finish over 1.4s (14 ticks) -> assisted.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), 1, 14, 0),
            Some(3)
        );
        // 2 physical dribbles within 2.5s -> assisted.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), 2, 18, 0),
            Some(3)
        );
        // 3+ physical dribbles isolation -> NOT assisted.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), 3, 18, 0),
            None
        );
    }
}

impl SimulationEngine {
    /// L2 飞行中干扰判定：当球已离手处于飞行阶段，决定防守人是否起跳封盖/干扰
    pub(in crate::engine) fn choose_contest(
        &mut self,
        def_idx: usize,
        roster: u8,
        cue: execution_hooks::ShotCue,
    ) -> bool {
        use execution_hooks::Reaction::{Jump, StayDown};
        let side = Self::policy_side(def_idx);
        let has_custom_def = self.decision_router.has_custom_provider_for_actor(
            side,
            Some(roster),
            crate::decision::DecisionKind::DefensiveDecision,
        );
        if self.decision_router.should_invoke_for_actor(
            side,
            Some(roster),
            crate::decision::DecisionKind::DefensiveDecision,
        ) {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("shot_cue".to_string(), format!("{cue:?}"));
            let legal = vec![
                crate::decision::LegalAction {
                    id: "jump_contest".to_string(),
                    label: "Jump Contest".to_string(),
                    description: "Jump to challenge the shot attempt".to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "stay_down".to_string(),
                    label: "Stay Down".to_string(),
                    description: "Stay grounded to avoid pump-fake fouls and box out".to_string(),
                    code_score: Some(0.3),
                },
            ];
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::DefensiveDecision,
                Some(roster),
                "Decide whether to jump to contest the shot or stay grounded.",
                legal,
                ctx,
                &mut rng,
            ) {
                if has_custom_def {
                    return chosen_id == "jump_contest";
                }
            }
        }
        let player = self.player_policy_observation(def_idx, roster);
        let proposed = execution_hooks::decide_without_rng(
            self.policies.at_player::<execution_hooks::Contest>(
                player,
                self.player_policy_slot(player.roster),
            ),
            &(player, cue),
            &[StayDown, Jump],
            &(),
            |_| Some(Jump),
            |_| true,
        );
        self.accept_policy::<execution_hooks::Contest>(def_idx, proposed) == Some(Jump)
    }

    /// 活球持球紧逼对抗切球抢断与下手犯规（FOUL_REACH_COMMON）裁决：
    /// 基于真实几何距离、护球/抢断属性、动作暴露与犯规谨慎度博弈，零堆分配、确定性。
    /// 返回 `Ok(true)` 表示触发了抢断或下手犯规（本拍持球流程结束）。
    pub(in crate::engine) fn evaluate_live_onball_steal_and_reach(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        owner_r: u8,
        ox: f64,
        oy: f64,
    ) -> Result<bool, RngBudgetExceeded> {
        if !matches!(
            self.state.ball.ball_state,
            BallState::Held | BallState::Dribble
        ) {
            return Ok(false);
        }
        if self.state.ball.pending_release.is_some() {
            return Ok(false);
        }
        let (is_gathered, is_driving_or_post, dribble_hand, dribble_switch_ticks) = {
            let hp = &self.state.players[usize::from(owner_r)];
            if hp.shot_windup_ticks > 0
                || hp.z_m > 0.05
                || (hp.action_state == PlayerActionState::Catch && hp.action_timer_ds >= 6)
            {
                return Ok(false);
            }
            (
                hp.footwork.dribble_status == crate::enums::DribbleStatus::Gathered,
                matches!(
                    hp.action_state,
                    PlayerActionState::Drive | PlayerActionState::PostBackdown
                ),
                hp.dribble_hand,
                hp.dribble_switch_ticks,
            )
        };
        let [bx, by, bz] = self.state.ball.position_m;
        let h_torso_r = self.teams[off_idx].players[usize::from(owner_r) % 15]
            .physical
            .collision_radius_m();
        let is_live_dribble_ball = self.state.ball.ball_state == BallState::Dribble && !is_gathered;

        let mut best_def: Option<(u8, u8, f64, f64, f64, bool)> = None;
        let mut close_defs: u8 = 0;
        for d_pos in 0..5 {
            let dr = self.state.team_states[def_idx].active_lineup_slots[d_pos];
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let dp = &self.state.players[usize::from(dr)];
            if dp.z_m > 0.05 || dp.contact_recovery_ticks > 0 {
                continue;
            }
            let d_body = libm::hypot(dp.x_m - ox, dp.y_m - oy);
            if d_body < 1.65 {
                close_defs = close_defs.saturating_add(1);
            }
            // 正在绕掩护挤过（NavScreen）时重心与手臂忙于摆脱掩护，无法顺手干净切球
            if dp.action_state == PlayerActionState::NavScreen {
                continue;
            }
            let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
            // 考虑双方躯干半径与持球护球偏移，中心距超过约 0.95–1.32m 时无法直接切到护球运球
            let reach_m =
                (1.02 + 0.25 * (d_snap.physical.wingspan_cm - 195.0) / 35.0).clamp(0.95, 1.32);
            // 真实 3D 球位可达性：运球时球偏移在左/右手外侧，优先以球心与躯干近距衡量切球半径
            let d_ball = libm::hypot(dp.x_m - bx, dp.y_m - by);
            let d = if is_live_dribble_ball {
                d_ball.min(d_body + 0.12)
            } else {
                d_body
            };
            if d > reach_m {
                continue;
            }
            // 防守人必须较正面向持球人运球平面（<= ~66°）才能发起干净切球
            let to_hx = ox - dp.x_m;
            let to_hy = oy - dp.y_m;
            let cos_f = if d_body > 1.0e-4 {
                (to_hx * libm::cos(dp.facing_rad) + to_hy * libm::sin(dp.facing_rad)) / d_body
            } else {
                1.0
            };
            if cos_f < 0.40 {
                continue;
            }
            // 躯干护球遮挡几何：检查持球人躯干中心是否严格位于防守人与篮球线段之间
            let seg_x = bx - dp.x_m;
            let seg_y = by - dp.y_m;
            let seg_len_sq = seg_x * seg_x + seg_y * seg_y;
            let torso_shielded = if is_live_dribble_ball && seg_len_sq > 1.0e-5 {
                let t = ((ox - dp.x_m) * seg_x + (oy - dp.y_m) * seg_y) / seg_len_sq;
                if t > 0.05 && t < 0.95 {
                    let cx = dp.x_m + t * seg_x;
                    let cy = dp.y_m + t * seg_y;
                    libm::hypot(ox - cx, oy - cy) < h_torso_r * 0.95
                } else {
                    false
                }
            } else {
                false
            };
            let def_spd = libm::hypot(dp.vx_m_s, dp.vy_m_s);
            let def_balance = (1.0 - (def_spd - 2.5).max(0.0) / 3.5).clamp(0.25, 1.0);
            let d_slot = (def_idx * 5 + d_pos) as u8;
            if best_def.is_none_or(|(_, _, bd, _, _, _)| d < bd) {
                best_def = Some((d_slot, dr, d, reach_m, def_balance, torso_shielded));
            }
        }
        let Some((d_slot, dr, d, reach_m, def_balance, torso_shielded)) = best_def else {
            return Ok(false);
        };

        let h_snap = &self.teams[off_idx].players[usize::from(owner_r) % 15];
        let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
        let caution = f64::from(
            self.player_harnesses[usize::from(d_slot)]
                .memory
                .foul_trouble_caution,
        );
        let (raw_steal, raw_foul) = crate::resolve::compute_live_onball_steal_and_foul_prob(
            h_snap,
            d_snap,
            d,
            reach_m,
            is_gathered,
            is_driving_or_post,
            close_defs >= 2,
            caution,
            &self.tunables,
        );
        let handle_norm =
            (f64::from(h_snap.attributes[AttrIdx::BallHandle]) / 99.0).clamp(0.0, 1.0);
        let off_hand = is_live_dribble_ball
            && crate::engine::l1_physics::kinematics::is_off_hand_dribble(
                h_snap.physical.dominant_hand,
                dribble_hand,
            );
        let (steal_geom_mult, foul_geom_mult) = if torso_shielded {
            // 隔着持球人躯干掏球：干净切球概率骤降，同时极易吹罚打手犯规
            (0.32, 1.45)
        } else if is_live_dribble_ball {
            (1.12, 0.92)
        } else {
            (1.0, 1.0)
        };
        let hand_vuln = if off_hand {
            1.0 + 0.35 * (1.0 - handle_norm)
        } else {
            1.0
        };
        let crossover_vuln = if is_live_dribble_ball && dribble_switch_ticks > 0 {
            1.0 + 0.25 * (1.0 - handle_norm)
        } else {
            1.0
        };
        let bounce_vuln = if is_live_dribble_ball && bz < 0.45 {
            1.12
        } else {
            1.0
        };
        // 高速奔跑/失衡时下手切球成功率大幅下降，同时打手犯规风险上升
        let p_steal = (raw_steal
            * def_balance
            * steal_geom_mult
            * hand_vuln
            * crossover_vuln
            * bounce_vuln)
            .clamp(0.0, 0.065);
        let p_foul = raw_foul * foul_geom_mult * (1.0 + 0.35 * (1.0 - def_balance));
        if p_steal + p_foul <= 1.0e-9 {
            return Ok(false);
        }

        let d_cid = canonical_actor_id(self.canonical_team_ids[def_idx], usize::from(dr) % 15);
        let u = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            d_cid,
            RngPurpose::StealRoll,
        )?;
        if u < p_steal {
            self.award_live_steal(off_idx, owner_r, dr, d_slot);
            return Ok(true);
        }
        if u < p_steal + p_foul {
            self.open_rip_through_foul(off_idx, owner_r, dr, ox, oy);
            return Ok(true);
        }
        Ok(false)
    }

    /// 活球抢断：球权交给防守方并以其抢断人位置建立新的进攻回合
    pub(in crate::engine) fn award_live_steal(
        &mut self,
        off_idx: usize,
        victim_r: u8,
        stealer_r: u8,
        stealer_slot: u8,
    ) {
        let def_idx = 1 - off_idx;
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        self.push_event(GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: victim_r,
            team_side: off_idx as u8,
            turnover_rule_code: RuleCode::NONE as u16,
            stealer_roster_idx: stealer_r,
            is_live_steal: 1,
        });
        self.state.possession_side = Some(def_side);
        self.record_defense_possession_outcome(def_idx, off_idx, 0);
        self.reset_possession_epoch();
        let sc = compute_shot_clock_reset(
            ShotClockScenario::LiveStealOrDefRebound,
            self.state.shot_clock_ds,
            self.state.game_clock_ds,
            &self.ruleset,
        );
        let gc_ds = self.state.game_clock_ds;
        crate::rules::set_clocks_exact_ds(&mut self.state, gc_ds, sc);
        self.state.shot_clock_running = sc.is_some();
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(stealer_slot);
        self.state.ball.last_touched_by_slot = Some(stealer_slot);
        self.state.ball.last_team_control_side = Some(def_side);
        let gather_tick = self.state.sim_tick;
        let gather_game_clock_ds = self.state.game_clock_ds;
        {
            let victim = &mut self.state.players[usize::from(victim_r)];
            victim.pump_fake_ticks = 0;
            if victim.action_state == PlayerActionState::PumpFake {
                victim.action_state = PlayerActionState::Idle;
            }
        }
        let (dx, dy) = {
            let dp = &mut self.state.players[usize::from(stealer_r)];
            dp.action_state = PlayerActionState::Catch;
            dp.action_timer_ds = 4;
            dp.feet_set_ticks = 0;
            dp.dribbles_since_catch = 0;
            dp.dribble_cycle_ds = 0;
            dp.dribble_hand = 0;
            dp.dribble_switch_ticks = 0;
            dp.footwork = crate::engine::frames::footwork_for_catch(
                dp.z_m > 0.02 || dp.vz_m_s > 0.0,
                gather_tick,
                gather_game_clock_ds,
            );
            (dp.x_m, dp.y_m)
        };
        self.state.ball.position_m = [dx, dy, 1.25];
        self.state.ball_in_frontcourt =
            self.player_control_is_in_frontcourt(def_idx, stealer_r, dx);
        self.state.backcourt_8s_timer_ds = 0;
        self.start_offensive_possession(def_idx, false, true);
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: def_idx as u8,
            handler_roster_idx: stealer_r,
            trigger_kind: 3,
            new_shot_clock_ds: crate::engine::encode_shot_clock_opt(self.state.shot_clock_ds),
        });
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::POSSESSION_CHANGED
                | crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED,
        );
    }
}

#[cfg(test)]
mod dribble_hand_and_steal_geometry_tests {
    use super::*;
    use crate::model::NullSimSink;
    use crate::test_common::make_init_spec;

    #[test]
    fn sync_ball_with_owner_places_ball_on_left_right_and_crossover_centerline() {
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&make_init_spec(42), &mut sink).unwrap();
        let h0 = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Dribble;
        {
            let hp = &mut engine.state.players[usize::from(h0)];
            hp.x_m = 4.0;
            hp.y_m = 0.0;
            hp.z_m = 0.0;
            hp.facing_rad = 0.0; // facing +x: right hand is -y, left hand is +y
            hp.footwork.dribble_status = DribbleStatus::Dribbling;
            hp.shot_windup_ticks = 0;
            hp.pump_fake_ticks = 0;
        }

        // Right hand (+1) -> y < 0
        engine.state.players[usize::from(h0)].dribble_hand = 1;
        engine.state.players[usize::from(h0)].dribble_switch_ticks = 0;
        engine.sync_ball_with_owner();
        assert!(engine.state.ball.position_m[1] < -0.20);

        // Left hand (-1) -> y > 0
        engine.state.players[usize::from(h0)].dribble_hand = -1;
        engine.state.players[usize::from(h0)].dribble_switch_ticks = 0;
        engine.sync_ball_with_owner();
        assert!(engine.state.ball.position_m[1] > 0.20);

        // Crossover centerline transit (dribble_switch_ticks >= 2) -> y ~ 0
        engine.state.players[usize::from(h0)].dribble_switch_ticks = 2;
        engine.sync_ball_with_owner();
        assert!(engine.state.ball.position_m[1].abs() < 1e-6);
    }

    #[test]
    fn torso_shielding_reduces_live_steals_and_raises_reach_fouls() {
        let mut exposed_steals = 0u32;
        let mut shielded_steals = 0u32;
        let mut exposed_fouls = 0u32;
        let mut shielded_fouls = 0u32;

        for shielded in [false, true] {
            let mut sink = NullSimSink;
            let mut engine = SimulationEngine::new(&make_init_spec(77), &mut sink).unwrap();
            let h0 = engine.state.team_states[0].active_lineup_slots[0];
            let a0 = engine.state.team_states[1].active_lineup_slots[0];

            for t in 1..=600u32 {
                engine.state.sim_tick = t;
                engine.state.possession_id = t;
                engine.state.possession_tick = 10;
                engine.state.game_phase = GamePhase::LiveBall;
                engine.state.possession_side = Some(CommandSide::Home);
                engine.state.ball.owner_slot = Some(0);
                engine.state.ball.ball_state = BallState::Dribble;
                engine.clear_pending_shot();
                engine.state.rng_sample_counters.0.fill([0; 9]);
                engine.current_tick_events.clear();

                // Handler at (4.0, 0.0) facing +x; defender at (4.0, -0.82) facing +y (on handler's right hip)
                {
                    let hp = &mut engine.state.players[usize::from(h0)];
                    hp.x_m = 4.0;
                    hp.y_m = 0.0;
                    hp.z_m = 0.0;
                    hp.vx_m_s = 0.0;
                    hp.vy_m_s = 0.0;
                    hp.facing_rad = 0.0;
                    hp.action_state = PlayerActionState::Drive;
                    hp.shot_windup_ticks = 0;
                    hp.pump_fake_ticks = 0;
                    hp.footwork.dribble_status = DribbleStatus::Dribbling;
                    // Shielded: left hand (-1 -> y=+0.24, handler torso sits between defender at y=-0.82 and ball at y=+0.24)
                    // Exposed: right hand (+1 -> y=-0.24, ball directly on defender's side)
                    hp.dribble_hand = if shielded { -1 } else { 1 };
                    hp.dribble_switch_ticks = 0;
                }
                {
                    let dp = &mut engine.state.players[usize::from(a0)];
                    dp.x_m = 4.0;
                    dp.y_m = -0.82;
                    dp.z_m = 0.0;
                    dp.vx_m_s = 0.0;
                    dp.vy_m_s = 0.0;
                    dp.facing_rad = core::f64::consts::FRAC_PI_2;
                    dp.action_state = PlayerActionState::DefSlide;
                    dp.contact_recovery_ticks = 0;
                }
                // Move other defenders away so only a0 contests
                for d_pos in 1..5 {
                    let dr = engine.state.team_states[1].active_lineup_slots[d_pos];
                    engine.state.players[usize::from(dr)].x_m = -5.0;
                    engine.state.players[usize::from(dr)].y_m = 0.0;
                }
                engine.sync_ball_with_owner();

                let triggered = engine
                    .evaluate_live_onball_steal_and_reach(0, 1, h0, 4.0, 0.0)
                    .unwrap();
                if triggered {
                    let was_steal = engine.current_tick_events.as_slice().iter().any(|ev| {
                        matches!(
                            ev.payload,
                            GameRecordEventPayload::TurnoverCommitted { is_live_steal: 1, .. }
                        )
                    });
                    if was_steal {
                        if shielded {
                            shielded_steals += 1;
                        } else {
                            exposed_steals += 1;
                        }
                    } else if shielded {
                        shielded_fouls += 1;
                    } else {
                        exposed_fouls += 1;
                    }
                }
            }
        }
        assert!(
            exposed_steals > shielded_steals,
            "shielding ball behind torso must reduce steals: exposed={exposed_steals}, shielded={shielded_steals}"
        );
        assert!(
            shielded_fouls >= exposed_fouls,
            "reaching across handler torso must draw at least as many reach-in fouls: shielded={shielded_fouls}, exposed={exposed_fouls}"
        );
    }
}
