//! L3 运动转译与动作提交层（Motor Translation & Action Commit）。
//!
//! 职责：
//! 1. 将全部 10 名球员唯一的 `ActiveIntent` 转译为单一 `MotorCommand`（彻底取代双轨混合）；
//! 2. 提交持球动作（投篮起跳/释放、传球发起、突破/背打步法），调用既有 L2 规则接口闭环。
//! 3. 绝不跨队写入防守状态，绝无 `sin(phase)` 伪摆动。

use crate::engine::l1_physics::{feasibility, kinematics::begin_live_dribble};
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
        // 防守方本拍已参与换防的位掩码，防止两名防守人在同一拍来回重复交换；
        // passive_synced_def_mask 记录已被对位队友原子同步 motor 的被动换防方，避免 pos_idx < other_def 时被后续迭代覆写
        let mut switched_def_mask: u8 = 0;
        let mut passive_synced_def_mask: u8 = 0;

        for slot in 0..10 {
            let team_idx = slot / 5;
            let pos_idx = slot % 5;
            let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
            if roster == ROSTER_IDX_NONE {
                self.player_harnesses[slot].motor = MotorCommand::default();
                continue;
            }
            if team_idx != off_idx && (passive_synced_def_mask & (1u8 << pos_idx)) != 0 {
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
            let ([tx, ty], _) = {
                let p = &self.state.players[usize::from(roster)];
                let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                let max_decel =
                    6.5 + (f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0) * 2.8;
                feasibility::project_nav_target(
                    &self.geom,
                    [p.x_m, p.y_m],
                    [p.vx_m_s, p.vy_m_s],
                    h.intent.target_xy,
                    max_decel,
                    0.85,
                    0.42,
                )
            };
            let dist_to_tgt = libm::hypot(tx - my_xy[0], ty - my_xy[1]);

            let is_unplanted_catch_handler = team_idx == off_idx
                && self.state.ball.owner_slot == Some(slot as u8)
                && {
                    let hp = &self.state.players[usize::from(roster)];
                    if hp.action_state == PlayerActionState::Catch && hp.action_timer_ds > 0 {
                        let pass_age = self
                            .state
                            .sim_tick
                            .saturating_sub(self.state.ball.last_pass_completed_tick);
                        let is_planted = self.state.ball.last_passer_roster_idx.is_some()
                            && hp.footwork.gather_tick
                                == Some(self.state.ball.last_pass_completed_tick)
                            && u32::from(hp.action_timer_ds).saturating_add(pass_age) >= 8;
                        !is_planted
                    } else {
                        false
                    }
                };
            let (tx, ty) = if is_unplanted_catch_handler {
                let hp = &self.state.players[usize::from(roster)];
                nav_bounds.clamp(my_xy[0] + hp.vx_m_s * 0.25, my_xy[1] + hp.vy_m_s * 0.25)
            } else {
                (tx, ty)
            };
            let (speed_mode, action_override, holding_screen, facing_target) =
                if is_unplanted_catch_handler {
                    (SpeedMode::Jog, None, false, [rim_xy.0, rim_xy.1])
                } else {
                    match h.intent.kind {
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
                IntentKind::PopOut | IntentKind::Relocate => {
                    let use_sprint = dist_to_tgt > 1.8;
                    (
                        if use_sprint {
                            SpeedMode::Sprint
                        } else if dist_to_tgt > 0.40 {
                            SpeedMode::Jog
                        } else {
                            SpeedMode::HoldGround
                        },
                        None,
                        false,
                        if use_sprint { [tx, ty] } else { ball_xy },
                    )
                }
                IntentKind::SetScreen => {
                    if dist_to_tgt <= 0.85 {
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
                    let ball_dist_rim = libm::hypot(rim_xy.0 - ball_xy[0], rim_xy.1 - ball_xy[1]);
                    let use_sprint = dist_to_tgt > 1.15 || ball_dist_rim > self.geom.half_length_m;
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
                        if use_sprint && dist_to_tgt > 1.5 {
                            [tx, ty]
                        } else {
                            ball_xy
                        },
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
                IntentKind::BoxOut => {
                    let opp_xy = if usize::from(h.intent.target_slot) < 10
                        && h.belief.actors[usize::from(h.intent.target_slot)].active
                    {
                        h.belief.actors[usize::from(h.intent.target_slot)].pos_xy
                    } else {
                        [rim_xy.0, rim_xy.1]
                    };
                    (
                        SpeedMode::DefSlide,
                        Some(PlayerActionState::BoxOut),
                        false,
                        opp_xy,
                    )
                }
                    }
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

            // 若防守人自主选择了 SwitchAssign，则在本方 defense_plans 内完成原子双向对位同步并即时唤醒 other_def（严禁跨队读写）
            if h.intent.kind == IntentKind::SwitchAssign
                && team_idx != off_idx
                && h.intent.target_slot < 10
                && usize::from(h.intent.target_slot) / 5 == off_idx
                && (switched_def_mask & (1u8 << pos_idx)) == 0
            {
                let target_off_pos = usize::from(h.intent.target_slot) % 5;
                let swap_info = {
                    let matchups = self.state.defense_plans[team_idx].matchups_mut();
                    if matchups[pos_idx] as usize != target_off_pos {
                        matchups
                            .iter()
                            .position(|&m| usize::from(m) == target_off_pos)
                            .and_then(|other_def| {
                                if (switched_def_mask & (1u8 << other_def)) != 0 {
                                    None
                                } else {
                                    matchups.swap(pos_idx, other_def);
                                    Some((other_def, usize::from(matchups[other_def])))
                                }
                            })
                    } else {
                        None
                    }
                };
                if let Some((other_def, other_new_off_pos)) = swap_info {
                    switched_def_mask |= (1u8 << pos_idx) | (1u8 << other_def);
                    let other_slot = team_idx * 5 + other_def;
                    let other_new_off_slot = (off_idx * 5 + other_new_off_pos) as u8;
                    let other_h = &mut self.player_harnesses[other_slot];
                    other_h.next_decision_tick = self.state.sim_tick;
                    other_h.intent.commit_ticks = 0;
                    other_h.intent.target_slot = other_new_off_slot;
                    other_h.intent.arrived_signaled = false;
                    // 原子更新 other_def 本拍完整 motor 状态，彻底消除 1-tick 对位撕裂与槽位顺序不对称
                    let new_off_b = other_h.belief.actors[usize::from(other_new_off_slot)];
                    if new_off_b.active {
                        let (new_tx, new_ty) =
                            nav_bounds.clamp(new_off_b.pos_xy[0], new_off_b.pos_xy[1]);
                        let other_xy = other_h.belief.actors[other_slot].pos_xy;
                        let dist_new = libm::hypot(new_tx - other_xy[0], new_ty - other_xy[1]);
                        let new_facing = libm::atan2(new_ty - other_xy[1], new_tx - other_xy[0]);
                        other_h.intent.target_xy = [new_tx, new_ty];
                        other_h.motor = MotorCommand {
                            target_xy: [new_tx, new_ty],
                            speed_mode: if dist_new > 1.8 {
                                SpeedMode::Sprint
                            } else {
                                SpeedMode::DefSlide
                            },
                            facing_rad: new_facing,
                            active: true,
                            action_override: None,
                            holding_screen: false,
                            crash_board: false,
                            avoidance_exempt: false,
                        };
                        passive_synced_def_mask |= 1u8 << other_def;
                    }
                }
            }

            // 防守人处于自身 ContestShot 意图且在自身 WorldBelief 中观测到对手公开投篮起势时，自主起跳封盖（允许贴身 <= 2.2m 起跳，消除与 Closeout 覆写冲突）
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
                let mut contesting_in_air = {
                    let dp = &self.state.players[usize::from(roster)];
                    dp.action_state == PlayerActionState::ContestJump
                        && (dp.z_m > 0.02 || dp.vz_m_s > 0.0)
                };
                if shooter_windup {
                    let d_to_shooter =
                        libm::hypot(target_b.pos_xy[0] - my_xy[0], target_b.pos_xy[1] - my_xy[1]);
                    if d_to_shooter <= 2.2 {
                        let d_snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                        let dp = &mut self.state.players[usize::from(roster)];
                        if dp.z_m <= 0.02 && dp.vz_m_s <= 0.0 {
                            dp.action_state = PlayerActionState::ContestJump;
                            dp.action_timer_ds = dp.action_timer_ds.max(5);
                            dp.vz_m_s =
                                2.4 + 0.9 * f64::from(d_snap.attributes[AttrIdx::Vertical]) / 99.0;
                            contesting_in_air = true;
                        }
                    }
                }
                if contesting_in_air {
                    self.player_harnesses[slot].motor.action_override =
                        Some(PlayerActionState::ContestJump);
                    self.player_harnesses[slot].motor.speed_mode = SpeedMode::HoldGround;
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

        // 若有活球挡拆掩护接触，先记录 PnR 审计（避免持球人擦碰掩护处于 contact_recovery 时漏记）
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

        let intent = self.player_harnesses[slot].intent;
        // 若处于动作后摇/碰撞硬直或非站稳接球（脱手/移动/受压）稳定期，不发起冲突动作；
        // 站稳空位接球（planted_receive: action_timer_ds + pass_age >= 8）允许立即 CatchAndShoot 或 Pass，但禁止在稳定期直接 Drive/PostUp
        {
            let p = &self.state.players[usize::from(owner_r)];
            let in_action_recovery = p.contact_recovery_ticks >= 4
                || (p.action_timer_ds > 0
                    && matches!(
                        p.action_state,
                        PlayerActionState::Pass
                            | PlayerActionState::ShootJumper
                            | PlayerActionState::Layup
                            | PlayerActionState::Dunk
                    ));
            if in_action_recovery {
                return Ok(());
            }
            if p.action_state == PlayerActionState::Catch && p.action_timer_ds > 0 {
                let pass_age = self
                    .state
                    .sim_tick
                    .saturating_sub(self.state.ball.last_pass_completed_tick);
                let is_planted_catch = self.state.ball.last_passer_roster_idx.is_some()
                    && p.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick)
                    && u32::from(p.action_timer_ds).saturating_add(pass_age) >= 8;
                if !is_planted_catch {
                    return Ok(());
                }
                if !matches!(intent.kind, IntentKind::Shoot | IntentKind::Pass) {
                    return Ok(());
                }
            }
        }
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
                    // 起势阶段使用 SHOT_WINDUP 唤醒 GuardBall 防守人扑防，避免提前打断已在 ContestShot 中的封盖意图
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_WINDUP);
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
                begin_live_dribble(shooter);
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
                begin_live_dribble(p);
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
        let (rx, ry, rvx, rvy) = {
            let rp = &self.state.players[usize::from(target_r)];
            (rp.x_m, rp.y_m, rp.vx_m_s, rp.vy_m_s)
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let passer_snap = &self.teams[off_idx].players[usize::from(passer_r) % 15];
        let pass_skill = (0.65 * f64::from(passer_snap.attributes[AttrIdx::PassAccuracy])
            + 0.35 * f64::from(passer_snap.attributes[AttrIdx::Strength]))
            / 99.0;
        let speed_mult = 0.88 + 0.24 * pass_skill;
        let pass_speed_mps = 14.0 * speed_mult;
        let target_cue = self.player_harnesses[usize::from(passer_slot_u8)]
            .belief
            .actors[usize::from(target_slot_u8)]
            .signal_cue;
        let lead_factor = crate::engine::l3_cognition::affordance::pass_lead_factor(
            [rx, ry],
            [rvx, rvy],
            rim_xy,
            target_cue,
        );
        let Some(validated_lead) = feasibility::solve_intercept_xy(
            &self.geom,
            [px, py],
            [rx, ry],
            [rvx, rvy],
            pass_speed_mps,
            lead_factor,
        ) else {
            // Receiver is out of bounds or sprinting OOB: abort pass and re-evaluate.
            let h = &mut self.player_harnesses[usize::from(passer_slot_u8)];
            h.next_decision_tick = self.state.sim_tick;
            h.intent.commit_ticks = 0;
            return;
        };
        let _ = lead_xy;
        let lead_xy = validated_lead;
        let dist = libm::hypot(lead_xy[0] - px, lead_xy[1] - py).max(0.5);
        let target_rim_dist_m = libm::hypot(lead_xy[0] - rim_xy.0, lead_xy[1] - rim_xy.1);
        let passer_rim_dist_m = libm::hypot(px - rim_xy.0, py - rim_xy.1);

        // 基于传球人局部 WorldBelief 评估传球通道拥挤度（0.0 = 空旷，1.0 = 防守人紧贴传球路线）
        let mut min_lane_d = 99.0_f64;
        let seg_dx = lead_xy[0] - px;
        let seg_dy = lead_xy[1] - py;
        let seg_len_sq = (seg_dx * seg_dx + seg_dy * seg_dy).max(1.0e-6);
        let belief = self.player_harnesses[usize::from(passer_slot_u8)].belief;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            if !belief.actors[d_slot].active {
                continue;
            }
            let dxy = belief.actors[d_slot].pos_xy;
            let t = (((dxy[0] - px) * seg_dx + (dxy[1] - py) * seg_dy) / seg_len_sq)
                .clamp(0.08, 0.92);
            let proj_x = px + seg_dx * t;
            let proj_y = py + seg_dy * t;
            let d_lane = libm::hypot(dxy[0] - proj_x, dxy[1] - proj_y);
            if d_lane < min_lane_d {
                min_lane_d = d_lane;
            }
        }
        let lane_risk = ((1.85 - min_lane_d) / 1.85).clamp(0.0, 1.0);
        let is_dho = used_screen_recently && dist <= 2.4;
        let is_outlet = passer_rim_dist_m > self.geom.half_length_m && dist >= 9.0;
        let pass_kind = crate::engine::select_pass_kind(
            is_dho,
            false,
            lane_risk,
            dist,
            target_rim_dist_m,
            is_outlet,
            passer_rim_dist_m,
        );

        let start_pos_m = [px, py, 1.35];
        let target_pos_m = [lead_xy[0], lead_xy[1], 1.30];
        let flight_ticks = if pass_kind == crate::physics::pass::LOB {
            crate::physics::pass::lob_flight_ticks(start_pos_m, target_pos_m)
        } else {
            let base_dur =
                crate::physics::pass::default_duration_s(pass_kind, start_pos_m, target_pos_m);
            ((base_dur / speed_mult) * 10.0).ceil().clamp(2.0, 18.0) as u16
        };
        let dur_s = f64::from(flight_ticks) * 0.1;
        let init_vel =
            crate::physics::pass::velocity(pass_kind, start_pos_m, target_pos_m, 0.0, dur_s);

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
        self.state.ball.velocity_m_s = init_vel;
        self.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: passer_court,
            target_slot: target_court,
            pass_kind,
            is_extra_pass,
            ticks_elapsed: 0,
            total_flight_ticks: flight_ticks,
            start_pos_m,
            target_pos_m,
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
            pass_kind,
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
