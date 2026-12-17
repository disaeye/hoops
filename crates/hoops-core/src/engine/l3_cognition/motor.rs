//! L3 运动转译与动作提交层（Motor Translation & Action Commit）。
//!
//! 职责：
//! 1. 将全部 10 名球员唯一的 `ActiveIntent` 转译为单一 `MotorCommand`（彻底取代双轨混合）；
//! 2. 提交持球动作（投篮起跳/释放、传球发起、突破/背打步法），调用既有 L2 规则接口闭环。
//! 3. 绝不跨队写入防守状态，绝无 `sin(phase)` 伪摆动。

use crate::engine::l2_rules::shot_execution::{shot_action_for, shot_windup_for};
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, MotorCommand, SpeedMode};
use crate::engine::SimulationEngine;
use hoops_spec::AttrIdx;
use crate::enums::{
    BallState, CommandSide, DribbleStatus, PlayerActionState, ROSTER_IDX_NONE,
};
use crate::events::GameRecordEventPayload;
use crate::model::{PnrAuditEvent, BALL_RADIUS_M};
use crate::resolve::ShotForm;
use crate::rng::RngBudgetExceeded;
use crate::state::{CourtSlot, PassFlightContext, PendingShotRelease, ShotLifecycleState, ShotPhase};

impl SimulationEngine {
    /// 将全部 10 名球员的 `ActiveIntent` 转译为单一 `MotorCommand`（供 L1 kinematics 直接消费）。
    pub(in crate::engine) fn translate_all_intents_to_motor(
        &mut self,
        off_idx: usize,
        _def_idx: usize,
    ) {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);

        for slot in 0..10 {
            let team_idx = slot / 5;
            let pos_idx = slot % 5;
            let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
            if roster == ROSTER_IDX_NONE {
                self.player_harnesses[slot].motor = MotorCommand::default();
                continue;
            }
            let h = self.player_harnesses[slot];
            if self.player_has_pending_shot(roster)
                || self.state.players[usize::from(roster)].shot_windup_ticks > 0
            {
                let p = &self.state.players[usize::from(roster)];
                self.player_harnesses[slot].motor = MotorCommand {
                    target_xy: [p.x_m, p.y_m],
                    speed_mode: SpeedMode::HoldGround,
                    facing_rad: p.facing_rad,
                    active: true,
                    action_override: None,
                    holding_screen: false,
                    crash_board: false,
                    avoidance_exempt: false,
                };
                continue;
            }
            let my_xy = h.belief.actors[slot].pos_xy;
            let ball_xy = h.belief.ball.pos_xy;
            let (tx, ty) = nav_bounds.clamp(h.intent.target_xy[0], h.intent.target_xy[1]);
            let dist_to_tgt = libm::hypot(tx - my_xy[0], ty - my_xy[1]);

            let (speed_mode, action_override, holding_screen, facing_target) = match h.intent.kind {
                // --- 持球 ---
                IntentKind::Shoot => (
                    SpeedMode::HoldGround,
                    None,
                    false,
                    [rim_xy.0, rim_xy.1],
                ),
                IntentKind::Drive => (
                    SpeedMode::Sprint,
                    Some(PlayerActionState::Drive),
                    false,
                    [tx, ty],
                ),
                IntentKind::PostUp => (
                    SpeedMode::DefSlide,
                    Some(PlayerActionState::PostBackdown),
                    false,
                    [rim_xy.0, rim_xy.1],
                ),
                IntentKind::Pass | IntentKind::CallScreen | IntentKind::Hold => {
                    let is_gathered = self.state.players[usize::from(roster)]
                        .footwork
                        .dribble_status
                        == DribbleStatus::Gathered;
                    (
                        if is_gathered || dist_to_tgt <= 0.35 {
                            SpeedMode::HoldGround
                        } else {
                            SpeedMode::Jog
                        },
                        None,
                        false,
                        [rim_xy.0, rim_xy.1],
                    )
                }

                // --- 无球 ---
                IntentKind::Cut => (
                    SpeedMode::Sprint,
                    Some(PlayerActionState::Sprint),
                    false,
                    [tx, ty],
                ),
                IntentKind::PopOut | IntentKind::Relocate => (
                    if dist_to_tgt > 1.8 {
                        SpeedMode::Sprint
                    } else if dist_to_tgt > 0.40 {
                        SpeedMode::Jog
                    } else {
                        SpeedMode::HoldGround
                    },
                    None,
                    false,
                    ball_xy,
                ),
                IntentKind::SetScreen => {
                    if dist_to_tgt <= 1.25 {
                        (
                            SpeedMode::HoldGround,
                            Some(PlayerActionState::SetScreen),
                            true,
                            ball_xy,
                        )
                    } else {
                        (
                            SpeedMode::Sprint,
                            Some(PlayerActionState::Sprint),
                            false,
                            [tx, ty],
                        )
                    }
                }
                IntentKind::CrashBoard => (
                    SpeedMode::Sprint,
                    Some(PlayerActionState::Sprint),
                    false,
                    [rim_xy.0, rim_xy.1],
                ),
                IntentKind::TransitionBack => (
                    SpeedMode::Sprint,
                    Some(PlayerActionState::Sprint),
                    false,
                    [tx, ty],
                ),
                IntentKind::HoldSpace => {
                    // 稳脚待投：零伪摆动！
                    (SpeedMode::HoldGround, Some(PlayerActionState::Idle), false, ball_xy)
                }

                // --- 防守 ---
                IntentKind::GuardBall | IntentKind::DenyPass => {
                    let use_sprint = !self.state.ball_in_frontcourt || dist_to_tgt > 1.15;
                    (
                        if use_sprint {
                            SpeedMode::Sprint
                        } else if dist_to_tgt > 0.20 {
                            SpeedMode::DefSlide
                        } else {
                            SpeedMode::HoldGround
                        },
                        Some(if use_sprint {
                            PlayerActionState::Sprint
                        } else {
                            PlayerActionState::DefSlide
                        }),
                        false,
                        ball_xy,
                    )
                }
                IntentKind::ContestShot | IntentKind::RotateCloseout => (
                    SpeedMode::Closeout,
                    Some(PlayerActionState::Closeout),
                    false,
                    [tx, ty],
                ),
                IntentKind::HelpRim => (
                    if dist_to_tgt > 1.15 {
                        SpeedMode::Sprint
                    } else {
                        SpeedMode::DefSlide
                    },
                    Some(PlayerActionState::DefSlide),
                    false,
                    ball_xy,
                ),
                IntentKind::StuntRecover => (
                    if dist_to_tgt > 1.15 {
                        SpeedMode::Sprint
                    } else {
                        SpeedMode::DefSlide
                    },
                    Some(PlayerActionState::DefSlide),
                    false,
                    ball_xy,
                ),
                IntentKind::FightOverScreen | IntentKind::GoUnderScreen => (
                    SpeedMode::Sprint,
                    Some(PlayerActionState::NavScreen),
                    false,
                    ball_xy,
                ),
                IntentKind::SwitchAssign => (
                    SpeedMode::DefSlide,
                    Some(PlayerActionState::DefSlide),
                    false,
                    [tx, ty],
                ),
                IntentKind::BoxOut => (
                    SpeedMode::DefSlide,
                    Some(PlayerActionState::BoxOut),
                    false,
                    [rim_xy.0, rim_xy.1],
                ),
            };

            let facing_rad = {
                let fx = facing_target[0] - my_xy[0];
                let fy = facing_target[1] - my_xy[1];
                if libm::hypot(fx, fy) > 1.0e-4 {
                    libm::atan2(fy, fx)
                } else {
                    self.state.players[usize::from(roster)].facing_rad
                }
            };

            self.player_harnesses[slot].motor = MotorCommand {
                target_xy: [tx, ty],
                speed_mode,
                facing_rad,
                active: true,
                action_override,
                holding_screen,
                crash_board: h.intent.kind == IntentKind::CrashBoard,
                avoidance_exempt: h.intent.kind == IntentKind::SetScreen,
            };

            // 若防守人自主选择了 SwitchAssign，则在本方 defense_plans 内完成对位交换（严禁跨队读写）
            if h.intent.kind == IntentKind::SwitchAssign
                && team_idx != off_idx
                && h.intent.target_slot < 10
                && usize::from(h.intent.target_slot) / 5 == off_idx
            {
                let target_off_pos = usize::from(h.intent.target_slot) % 5;
                let matchups = self.state.defense_plans[team_idx].matchups_mut();
                if matchups[pos_idx] as usize != target_off_pos {
                    if let Some(other_def) =
                        matchups.iter().position(|&m| usize::from(m) == target_off_pos)
                    {
                        matchups.swap(pos_idx, other_def);
                    }
                }
            }

            // 防守人处于自身 ContestShot 意图且在自身 WorldBelief 中观测到对手公开投篮起势时，自主起跳封盖（零跨队越权读写）
            if h.intent.kind == IntentKind::ContestShot
                && team_idx != off_idx
                && h.intent.target_slot < 10
            {
                let target_b = h.belief.actors[usize::from(h.intent.target_slot)];
                let shooter_windup = target_b.active
                    && matches!(
                        PlayerActionState::from_u8(target_b.action_cue),
                        Some(
                            PlayerActionState::ShootJumper
                                | PlayerActionState::Layup
                                | PlayerActionState::Dunk
                        )
                    );
                if shooter_windup {
                    let d_to_shooter =
                        libm::hypot(target_b.pos_xy[0] - my_xy[0], target_b.pos_xy[1] - my_xy[1]);
                    if (0.95..2.2).contains(&d_to_shooter) {
                        let d_snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                        let dp = &mut self.state.players[usize::from(roster)];
                        if dp.z_m <= 0.02 && dp.vz_m_s <= 0.0 {
                            dp.action_state = PlayerActionState::ContestJump;
                            dp.vz_m_s =
                                2.4 + 0.9 * f64::from(d_snap.attributes[AttrIdx::Vertical]) / 99.0;
                        }
                    }
                }
            }
        }
    }

    /// 持球动作提交：推进正在进行的投篮风摆/起跳，或根据持球人的 `ActiveIntent` 执行投篮、传球、突破或背打。
    pub(in crate::engine) fn commit_ball_handler_action(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        attack_dir: f64,
    ) -> Result<(), RngBudgetExceeded> {
        let slot = usize::from(owner_slot);
        let (ox, oy) = {
            let p = &self.state.players[usize::from(owner_r)];
            (p.x_m, p.y_m)
        };

        // 0. 推进正在进行中的投篮风摆 / ShotLifecycle 释放（保证 shot_lifecycle 100% 闭环）
        if let Some(pending) = self.state.ball.pending_release {
            if pending.shooter_roster_idx == owner_r {
                if self.landing_zone_foul_during_windup(off_idx, owner_r)? {
                    return Ok(());
                }
                let release_due = if self.state.shot_lifecycle.is_active() {
                    self.state
                        .shot_lifecycle
                        .release_at_tick
                        .is_some_and(|t| self.state.sim_tick >= t)
                } else {
                    self.state.players[usize::from(owner_r)].shot_windup_ticks <= 1
                };
                if release_due {
                    let (nearest_def_slot, nearest_def_r, min_def_d) =
                        self.find_nearest_defender_physical(def_idx, ox, oy);
                    let takeoff_snapshot = self.state.shot_lifecycle.takeoff_snapshot;
                    let off_screen = self.pending_shot_off_screen
                        == Some((self.state.possession_id, owner_r));
                    self.state.players[usize::from(owner_r)].shot_windup_ticks = 0;
                    self.state.ball.pending_release = None;
                    self.state.shot_lifecycle = ShotLifecycleState::default();
                    self.pending_shot_off_screen = None;
                    self.release_field_goal(
                        off_idx,
                        owner_slot,
                        owner_r,
                        nearest_def_slot,
                        nearest_def_r,
                        min_def_d,
                        pending.is_catch_and_shoot,
                        pending.deferred_foul,
                        takeoff_snapshot,
                        off_screen,
                    )?;
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_RELEASED);
                    return Ok(());
                } else {
                    let p = &mut self.state.players[usize::from(owner_r)];
                    p.shot_windup_ticks = p.shot_windup_ticks.saturating_sub(1);
                    return Ok(());
                }
            }
        }

        // 若处于投篮后摇/接球硬直期间，先不重复发起新动作
        let intent = self.player_harnesses[slot].intent;
        // 同步本队自教练观测帧（仅本方公开意图遥测，0 堆分配）
        self.intent.decision_owner[off_idx] = Some((self.state.possession_id, owner_slot, owner_r));
        self.intent.self_coach[off_idx].decision_action = match intent.kind {
            IntentKind::Shoot => 0,
            IntentKind::Pass => 1,
            IntentKind::Drive => 2,
            IntentKind::PostUp => 3,
            IntentKind::CallScreen => 4,
            _ => 5,
        };
        let rim_xy = self.geom.rim_xy(attack_dir);

        // 若有活球挡拆掩护接触，记录 PnR 审计（保证 physics_budget PnR audit 与统计完整）
        let used_screen_recently = self.state.play_screen_contact_ds[off_idx] > 0
            || self.state.screen_ready_ticks[off_idx] > 0
            || self.screen_used_this_tick;
        if (self.state.play_screen_contact_ds[off_idx] > 0 || self.screen_used_this_tick)
            && self.pending_audit.pnr_events.is_empty()
        {
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: if off_idx == 0 { CommandSide::Home } else { CommandSide::Away },
                coverage: self.audit_defensive_coverage(def_idx),
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: false,
                extra_pass_to_corner: false,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: false,
                big_forced_iso: false,
            });
        }

        match intent.kind {
            IntentKind::Shoot => {
                // 0.3s 规则检查：若剩余时间不足且非空中补篮则不合法
                if self.state.ball.live_ball_03s_restricted {
                    return Ok(());
                }
                let dist_rim = libm::hypot(rim_xy.0 - ox, rim_xy.1 - oy);
                let form = if dist_rim < 2.25 {
                    let dunk_attr =
                        self.teams[off_idx].players[usize::from(owner_r) % 15].attributes
                            [AttrIdx::Dunk];
                    if dunk_attr >= 80 && dist_rim < 1.45 {
                        ShotForm::Dunk
                    } else {
                        ShotForm::Layup
                    }
                } else if dist_rim < 3.85
                    && !self.geom.is_three_pointer(ox, oy, attack_dir)
                    && self.state.players[usize::from(owner_r)].action_state
                        == PlayerActionState::Drive
                {
                    ShotForm::Floater
                } else {
                    ShotForm::Jumper
                };
                let is_catch_and_shoot = self.state.players[usize::from(owner_r)]
                    .dribbles_since_catch
                    == 0
                    && self
                        .state
                        .sim_tick
                        .saturating_sub(self.state.ball.last_pass_completed_tick)
                        <= 8;
                let action_for_windup = match form {
                    ShotForm::Dunk => PlayerActionState::Dunk,
                    ShotForm::Layup => PlayerActionState::Layup,
                    ShotForm::Jumper | ShotForm::Floater => PlayerActionState::ShootJumper,
                };
                let (pivot_lifted, already_airborne) = {
                    let sp = &self.state.players[usize::from(owner_r)];
                    (
                        sp.footwork.pivot_lifted_for_shot_or_pass,
                        sp.z_m > 0.0
                            || sp.vz_m_s > 0.0
                            || sp.footwork.dribble_status == DribbleStatus::AirborneWithBall,
                    )
                };
                let windup = if pivot_lifted {
                    0
                } else {
                    shot_windup_for(&self.tunables, action_for_windup, is_catch_and_shoot)
                };
                let (nearest_def_slot, nearest_def_r, min_def_d) =
                    self.find_nearest_defender_physical(def_idx, ox, oy);

                // 防守起跳封盖由防守人自身 translate_intents_to_motor 根据 WorldBelief 自主触发（无跨队读写）

                if windup == 0 {
                    self.release_field_goal(
                        off_idx,
                        owner_slot,
                        owner_r,
                        nearest_def_slot,
                        nearest_def_r,
                        min_def_d,
                        is_catch_and_shoot,
                        None,
                        None,
                        used_screen_recently,
                    )?;
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_RELEASED);
                } else {
                    let sim_tick = self.state.sim_tick;
                    let game_clock_ds = self.state.game_clock_ds;
                    let release_at = sim_tick.saturating_add(u32::from(windup));
                    let is_near_rim_finish = matches!(form, ShotForm::Layup | ShotForm::Dunk);
                    let takeoff_at = if is_near_rim_finish {
                        sim_tick
                    } else if windup <= 2 {
                        release_at
                    } else {
                        sim_tick.saturating_add(u32::from(windup - 1))
                    };
                    let shooter = &mut self.state.players[usize::from(owner_r)];
                    crate::engine::frames::register_gather(
                        &mut shooter.footwork,
                        shooter.x_m,
                        shooter.y_m,
                        sim_tick,
                        game_clock_ds,
                    );
                    shooter.action_state = shot_action_for(form);
                    shooter.action_timer_ds = u16::from(windup);
                    shooter.shot_windup_ticks = windup;
                    shooter.facing_rad = libm::atan2(rim_xy.1 - oy, rim_xy.0 - ox);
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.pending_release = Some(PendingShotRelease {
                        shooter_roster_idx: owner_r,
                        is_catch_and_shoot,
                        deferred_foul: None,
                    });
                    self.state.shot_lifecycle = if already_airborne {
                        ShotLifecycleState {
                            phase: ShotPhase::AirRise,
                            takeoff_at_tick: None,
                            release_at_tick: Some(release_at),
                            takeoff_snapshot: None,
                        }
                    } else {
                        ShotLifecycleState {
                            phase: ShotPhase::GroundPrep,
                            takeoff_at_tick: Some(takeoff_at),
                            release_at_tick: Some(release_at),
                            takeoff_snapshot: None,
                        }
                    };
                    if is_near_rim_finish && !already_airborne {
                        self.advance_shot_phase_before_vertical();
                    }
                    self.sync_ball_with_owner();
                    if used_screen_recently {
                        self.pending_shot_off_screen = Some((self.state.possession_id, owner_r));
                        if self.pending_audit.pnr_events.is_empty() {
                            let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
                            self.pending_audit.pnr_events.push(PnrAuditEvent {
                                tick: self.state.sim_tick,
                                possession_id: self.state.possession_id,
                                offense_side: if off_idx == 0 { CommandSide::Home } else { CommandSide::Away },
                                coverage: self.audit_defensive_coverage(def_idx),
                                handler_pullup_3: is_three,
                                passed_out_of_blitz: false,
                                roller_drew_help: false,
                                extra_pass_to_corner: false,
                                open_corner_3_attempt: false,
                                handler_tov: false,
                                pre_switch_triggered: false,
                                big_forced_iso: false,
                            });
                        }
                    }
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_RELEASED);
                }
            }
            IntentKind::Pass => {
                let target_slot_u8 = intent.target_slot;
                if target_slot_u8 < 10 && usize::from(target_slot_u8) / 5 == off_idx {
                    let target_pos = usize::from(target_slot_u8) % 5;
                    let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
                    if target_r != ROSTER_IDX_NONE && target_r != owner_r {
                        self.execute_l3_pass(
                            off_idx,
                            owner_slot,
                            owner_r,
                            target_slot_u8,
                            target_r,
                            intent.target_xy,
                            used_screen_recently,
                        );
                    }
                }
            }
            IntentKind::Drive => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                if shooter.footwork.dribble_status == DribbleStatus::Gathered {
                    return Ok(());
                }
                shooter.action_state = PlayerActionState::Drive;
                shooter.action_timer_ds = shooter.action_timer_ds.max(4);
                if shooter.footwork.dribble_status == DribbleStatus::LiveTripleThreat {
                    shooter.footwork.dribble_status = DribbleStatus::Dribbling;
                }
                self.state.ball.ball_state = BallState::Dribble;
                self.sync_ball_with_owner();
                if used_screen_recently && self.pending_audit.pnr_events.is_empty() {
                    self.pending_audit.pnr_events.push(PnrAuditEvent {
                        tick: self.state.sim_tick,
                        possession_id: self.state.possession_id,
                        offense_side: if off_idx == 0 { CommandSide::Home } else { CommandSide::Away },
                        coverage: self.audit_defensive_coverage(def_idx),
                        handler_pullup_3: false,
                        passed_out_of_blitz: false,
                        roller_drew_help: false,
                        extra_pass_to_corner: false,
                        open_corner_3_attempt: false,
                        handler_tov: false,
                        pre_switch_triggered: false,
                        big_forced_iso: false,
                    });
                }
                self.interrupt_harnesses_on_world_event(abort_flags::HANDLER_DRIVING);
            }
            IntentKind::PostUp => {
                let p = &mut self.state.players[usize::from(owner_r)];
                if p.footwork.dribble_status == DribbleStatus::Gathered {
                    return Ok(());
                }
                p.action_state = PlayerActionState::PostBackdown;
                p.action_timer_ds = p.action_timer_ds.max(4);
                if p.footwork.dribble_status == DribbleStatus::LiveTripleThreat {
                    p.footwork.dribble_status = DribbleStatus::Dribbling;
                }
                self.state.ball.ball_state = BallState::Dribble;
                self.sync_ball_with_owner();
            }
            IntentKind::CallScreen | IntentKind::Hold => {
                let p = &mut self.state.players[usize::from(owner_r)];
                if p.action_state == PlayerActionState::Drive {
                    p.action_state = PlayerActionState::Dribble;
                }
            }
            _ => {}
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_l3_pass(
        &mut self,
        off_idx: usize,
        passer_slot_u8: u8,
        passer_r: u8,
        target_slot_u8: u8,
        target_r: u8,
        lead_xy: [f64; 2],
        used_screen_recently: bool,
    ) {
        let def_idx = 1 - off_idx;
        let (px, py) = {
            let p = &self.state.players[usize::from(passer_r)];
            (p.x_m, p.y_m)
        };
        let dist = libm::hypot(lead_xy[0] - px, lead_xy[1] - py).max(0.5);
        let pass_speed = 13.5_f64;
        let flight_ticks = ((dist / pass_speed) * 10.0).ceil().clamp(2.0, 12.0) as u16;
        let vx = (lead_xy[0] - px) / (f64::from(flight_ticks) * 0.1);
        let vy = (lead_xy[1] - py) / (f64::from(flight_ticks) * 0.1);

        let is_extra_pass = self
            .state
            .sim_tick
            .saturating_sub(self.state.ball.last_pass_completed_tick)
            <= 6;

        let passer_court = CourtSlot::try_from_raw(passer_slot_u8)
            .unwrap_or_else(|| CourtSlot::from_team_pos(off_idx, 0).unwrap());
        let target_court = CourtSlot::try_from_raw(target_slot_u8)
            .unwrap_or_else(|| CourtSlot::from_team_pos(off_idx, 1).unwrap());

        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;
        self.state.ball.last_touched_by_slot = Some(passer_slot_u8);
        self.state.ball.position_m = [px, py, 1.35 + BALL_RADIUS_M];
        self.state.ball.velocity_m_s = [vx, vy, 0.35];
        self.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: passer_court,
            target_slot: target_court,
            pass_kind: 0,
            is_extra_pass,
            ticks_elapsed: 0,
            total_flight_ticks: flight_ticks,
            start_pos_m: [px, py, 1.35],
            target_pos_m: [lead_xy[0], lead_xy[1], 1.30],
            intercepted_by: None,
            will_bobble: false,
        });

        {
            let p = &mut self.state.players[usize::from(passer_r)];
            p.action_state = PlayerActionState::Pass;
            p.action_timer_ds = 3;
            p.facing_rad = libm::atan2(lead_xy[1] - py, lead_xy[0] - px);
            p.footwork.release_tick = Some(self.state.sim_tick);
        }

        self.push_event(GameRecordEventPayload::PassReleased {
            passer_roster_idx: passer_r,
            target_roster_idx: target_r,
            pass_kind: 0,
            is_extra_pass: u8::from(is_extra_pass),
            flight_ticks,
        });

        if used_screen_recently && self.pending_audit.pnr_events.is_empty() {
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: if off_idx == 0 { CommandSide::Home } else { CommandSide::Away },
                coverage: self.audit_defensive_coverage(def_idx),
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: false,
                extra_pass_to_corner: is_extra_pass,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: false,
                big_forced_iso: false,
            });
        }

        // 严格主体独立性：绝不跨队写入防守轮转状态！仅发出公开传球飞行事件通知。
        self.interrupt_harnesses_on_world_event(
            abort_flags::PASS_IN_FLIGHT | abort_flags::BALL_OWNER_CHANGED,
        );
    }

    fn find_nearest_defender_physical(&self, def_idx: usize, ox: f64, oy: f64) -> (u8, u8, f64) {
        let mut best_slot = (def_idx * 5) as u8;
        let mut best_r = ROSTER_IDX_NONE;
        let mut best_d = 99.0_f64;
        for d_pos in 0..5 {
            let dr = self.state.team_states[def_idx].active_lineup_slots[d_pos];
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let dp = &self.state.players[usize::from(dr)];
            let d = libm::hypot(dp.x_m - ox, dp.y_m - oy);
            if d < best_d {
                best_d = d;
                best_r = dr;
                best_slot = (def_idx * 5 + d_pos) as u8;
            }
        }
        (best_slot, best_r, best_d)
    }
}
