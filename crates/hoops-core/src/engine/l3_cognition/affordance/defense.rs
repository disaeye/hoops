//! L3 防守可供性生成（BoxOut / StuntRecover / ContestShot / IntentionalFoul / RotateCloseout / GuardBall / PnR / DenyPass / SwitchAssign / HelpRim）。

use super::shared::{
    build_tactical_state_view, compute_paint_tap_out_xy, eval_action_energy_cost_pts,
    eval_belief_shot_epv, eval_offensive_state_epv, is_shooting_action_cue,
    kinematic_arrival_time_s, sample_reachable_velocity_disk, DefenseCtx, BASE_POSS_EPV,
    HALFCOURT_BASE_EPV,
};
use crate::rotation::player_fatigue;
use super::{Affordance, AffordanceSet};
use crate::engine::l3_cognition::advantage::{AdvantageState, CourtSituation};
use crate::engine::l3_cognition::defensive_shell::{
    classify_defensive_shell_resolved, resolve_effective_matchups, ShellRole,
};
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, PublicCue};
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use crate::physics::PlayableBounds;
use hoops_spec::AttrIdx;

#[derive(Clone, Copy)]
struct OffBallDefEquilibrium {
    kind: IntentKind,
    target_xy: [f64; 2],
    expected_value: f32,
    risk_cost: f32,
    rim_threat_p: f64,
    help_dup_pen: f32,
    help_anchor_xy: [f64; 2],
    help_saved_epv: f32,
}

impl SimulationEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn extract_defense_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) -> Option<u8> {
        let belief = &self.player_harnesses[slot].belief;
        let my_xy = belief.actors[slot].pos_xy;
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(
            crate::engine::l1_physics::feasibility::NAV_MARGIN_X_M,
            crate::engine::l1_physics::feasibility::NAV_MARGIN_Y_M,
        );

        // 投篮在空中或篮板/自由球争抢期：卡位 BoxOut（兼顾 NBA 防守三秒 tap-out）
        if self.try_push_defense_rebound_box_out(
            slot, roster, off_idx, def_idx, attack_dir, rim_xy, my_xy, nav_bounds, out,
        ) {
            return None;
        }

        // 自身 NBA 防守三秒退防意识：油漆区计时 >= 1.2s 时主动提出最近点 tap-out 选项重置计时
        self.push_defense_early_3sec_tap_out(roster, attack_dir, my_xy, nav_bounds, out);

        let ctx = self.build_defense_ctx(
            slot, roster, off_idx, def_idx, attack_dir, rim_xy, my_xy, nav_bounds,
        );

        // 1. ContestShot：感知到对位进攻人（或近距离持球人）正在投篮
        self.push_defense_contest_shot(&ctx, out);

        // 1b. 己方开启战术故意犯规模式时，对位防守人（或 HackTarget 对位人）全力冲向目标实施战术犯规
        self.push_defense_intentional_foul(&ctx, out);

        // 2. 传球飞行中：射线投影接球人无人看守且本防守人是负责响应者时触发 RotateCloseout
        self.push_defense_pass_flight_closeout(&ctx, out);

        let shell_role_u8 = ctx.shell.role as u8;
        // 2a. M64 全场紧逼（FullCourtPress / ThreeQuarter）：球在后场时主动前压延误 8 秒并伺机边线 2v1 夹击
        let press_zone = self.coach_intents[def_idx].ball_pressure_zone;
        let in_press_backcourt = ctx.has_handler && {
            let hx = ctx.handler_xy[0] * ctx.attack_dir;
            let already_pressing = matches!(
                self.player_harnesses[slot].intent.kind,
                IntentKind::GuardBall | IntentKind::DenyPass | IntentKind::HelpRim
            );
            let exit_x = if already_pressing { 0.3 } else { -0.2 };
            match press_zone {
                crate::engine::l4_coach::coach_intent::BallPressureZone::FullCourtPress => {
                    hx < exit_x
                }
                crate::engine::l4_coach::coach_intent::BallPressureZone::ThreeQuarter => {
                    let enter_x = if already_pressing { -7.5 } else { -7.0 };
                    hx >= enter_x && hx < exit_x
                }
                crate::engine::l4_coach::coach_intent::BallPressureZone::HalfCourt => false,
            }
        };
        if in_press_backcourt {
            self.push_defense_full_court_press(&ctx, out);
            return Some(shell_role_u8);
        }

        // 2b. 联防壳层（Zone23 / Zone32 / Zone131）：持球人跨过半场后进入防区联动（含 0.8m 迟滞防半场线震荡）
        let in_zone_frontcourt = ctx.has_handler && {
            let x_fc = ctx.handler_xy[0] * ctx.attack_dir;
            let already_zone = matches!(
                self.player_harnesses[slot].intent.kind,
                IntentKind::DenyPass | IntentKind::HelpRim | IntentKind::GuardBall
            );
            if already_zone {
                x_fc > -0.3
            } else {
                x_fc > 0.5
            }
        };
        if self.coach_intents[def_idx].shell_structure.is_zone() && in_zone_frontcourt {
            self.push_defense_zone(&ctx, out);
            return Some(shell_role_u8);
        }

        // 3. 持球主防逻辑（GuardBall + 挡拆应对：FightOverScreen / GoUnderScreen / SwitchAssign）
        if ctx.is_on_ball {
            self.push_defense_on_ball_and_pnr(&ctx, out);
            return Some(shell_role_u8);
        }

        // 4. 无球防守逻辑：贴防/锁射手 + 掩护人换防 + X-Out 轮转 + 壳层分工协防博弈
        self.push_defense_off_ball_shell(&ctx, out);
        Some(shell_role_u8)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_push_defense_rebound_box_out(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        out: &mut AffordanceSet,
    ) -> bool {
        let belief = &self.player_harnesses[slot].belief;
        if !(belief.ball.is_shot
            || self.state.game_phase == crate::enums::GamePhase::ReboundScramble)
        {
            return false;
        }
        let pos_idx = slot % 5;
        let (my_off_slot_opt, off_xy) = if self.coach_intents[def_idx].shell_structure.is_zone() {
            // 联防篮板卡位：就近寻找防区/篮下最近的活跃进攻人；若视野中全员不可见则按槽位对称散开卡位
            let mut best_slot: Option<usize> = None;
            let mut best_d = f64::INFINITY;
            for o_pos in 0..5 {
                let o_slot = off_idx * 5 + o_pos;
                if !belief.actors[o_slot].active {
                    continue;
                }
                let oxy = belief.actors[o_slot].pos_xy;
                let d_me = libm::hypot(oxy[0] - my_xy[0], oxy[1] - my_xy[1]);
                let d_rim = libm::hypot(rim_xy.0 - oxy[0], rim_xy.1 - oxy[1]);
                let score = d_me + if d_rim > 8.5 { 4.0 } else { 0.0 };
                if score + 1.0e-6 < best_d {
                    best_d = score;
                    best_slot = Some(o_slot);
                }
            }
            if let Some(bs) = best_slot {
                (Some(bs), belief.actors[bs].pos_xy)
            } else {
                let spread_y = ((pos_idx as f64) - 2.0) * 1.15 * attack_dir;
                (None, [rim_xy.0 - attack_dir * 2.1, spread_y])
            }
        } else {
            let my_off_pos =
                usize::from(self.state.defense_plans[def_idx].matchups()[pos_idx]).min(4);
            let s = off_idx * 5 + my_off_pos;
            let xy = if belief.actors[s].active {
                belief.actors[s].pos_xy
            } else {
                [rim_xy.0 - attack_dir * 2.0, 0.0]
            };
            (Some(s), xy)
        };
        let to_rim_x = rim_xy.0 - off_xy[0];
        let to_rim_y = rim_xy.1 - off_xy[1];
        let len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
        let (bx, by) = nav_bounds.clamp(
            off_xy[0] + (to_rim_x / len) * 0.75,
            off_xy[1] + (to_rim_y / len) * 0.75,
        );
        let box_xy = [bx, by];
        let own_paint_ds_box = self.state.players[usize::from(roster)].paint_timer_ds;
        out.push(Affordance {
            kind: IntentKind::BoxOut,
            target_slot: my_off_slot_opt.map(|s| s as u8).unwrap_or(0xFF),
            target_xy: box_xy,
            expected_value: BASE_POSS_EPV,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: if self.ruleset.clocks.defensive_3sec_enabled
                && belief.ball.is_shot
                && own_paint_ds_box >= 18
            {
                0.78 + BASE_POSS_EPV * 0.50
            } else {
                0.04
            },
            commit_ticks: 6,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
        });
        if self.ruleset.clocks.defensive_3sec_enabled
            && belief.ball.is_shot
            && own_paint_ds_box >= 18
        {
            let tap_xy = compute_paint_tap_out_xy(&self.geom, nav_bounds, my_xy, attack_dir);
            out.push(Affordance {
                kind: IntentKind::StuntRecover,
                target_slot: 0xFF,
                target_xy: tap_xy,
                expected_value: 0.78 + BASE_POSS_EPV,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.02,
                commit_ticks: 2,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::ARRIVED_TARGET,
            });
        }
        true
    }

    fn push_defense_early_3sec_tap_out(
        &self,
        roster: u8,
        attack_dir: f64,
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        out: &mut AffordanceSet,
    ) {
        let own_paint_ds_early = self.state.players[usize::from(roster)].paint_timer_ds;
        let off_idx_for_3s = if usize::from(roster) < 15 { 1 } else { 0 };
        let closely_guarding_any = self.state.team_states[off_idx_for_3s]
            .active_lineup_slots
            .iter()
            .any(|&or_idx| {
                or_idx != ROSTER_IDX_NONE
                    && libm::hypot(
                        self.state.players[usize::from(or_idx)].x_m - my_xy[0],
                        self.state.players[usize::from(or_idx)].y_m - my_xy[1],
                    ) <= 1.05
            });
        if self.ruleset.clocks.defensive_3sec_enabled
            && !closely_guarding_any
            && own_paint_ds_early >= 17
        {
            let tap_xy = compute_paint_tap_out_xy(&self.geom, nav_bounds, my_xy, attack_dir);
            out.push(Affordance {
                kind: IntentKind::StuntRecover,
                target_slot: 0xFF,
                target_xy: tap_xy,
                expected_value: 0.78
                    + BASE_POSS_EPV * 0.85
                    + (f32::from(own_paint_ds_early) - 12.0) * 0.08,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.02,
                commit_ticks: 2,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::ARRIVED_TARGET,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_defense_ctx(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
    ) -> DefenseCtx {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let mem = &harness.memory;
        let pos_idx = slot % 5;

        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler =
            handler_slot < 10 && handler_slot / 5 == off_idx && belief.actors[handler_slot].active;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };

        // 读取己方基础对位槽位并执行去中心化转换停球/交叉对位（仅读自身 WorldBelief 与己方 defense_plans）
        let base_matchups = self.state.defense_plans[def_idx].matchups();
        let (eff_matchups, eff_on_ball_pos, _) = resolve_effective_matchups(
            belief,
            &self.geom,
            off_idx,
            def_idx,
            rim_xy,
            &base_matchups,
            has_handler,
            handler_slot,
            handler_xy,
        );
        let my_off_pos = usize::from(eff_matchups[pos_idx]).min(4);
        let my_off_slot = off_idx * 5 + my_off_pos;
        let my_off_r = self.state.team_states[off_idx].active_lineup_slots[my_off_pos];
        let my_off_belief = &belief.actors[my_off_slot];
        let my_off_xy = if my_off_belief.active {
            my_off_belief.pos_xy
        } else {
            [rim_xy.0 - attack_dir * 4.5, 0.0]
        };

        // 对位进攻人的公开投篮能力 + 局内热手记忆（射手重力第一性原理！）
        let my_off_three = if my_off_r != ROSTER_IDX_NONE {
            let os = &self.teams[off_idx].players[usize::from(my_off_r) % 15];
            f32::from(os.attributes[AttrIdx::ThreePoint]) / 99.0
        } else {
            0.65
        };
        let my_off_hot = if my_off_r != ROSTER_IDX_NONE {
            mem.shooter_hot_ema[usize::from(my_off_r) % 15]
        } else {
            0.50
        };
        // 距离/射程感知动态 shooter_gravity：有效三分射程内高重力，8.5m..12.5m 平滑衰减，后场 > 12.5m 趋近于 0
        let my_off_dist_rim = libm::hypot(rim_xy.0 - my_off_xy[0], rim_xy.1 - my_off_xy[1]);
        let range_full = (self.geom.three_arc_radius_m + 1.25).max(8.5);
        let range_zero = range_full + 4.0;
        let range_factor = if my_off_dist_rim <= range_full {
            1.0_f32
        } else if my_off_dist_rim >= range_zero {
            0.03_f32
        } else {
            let t = ((my_off_dist_rim - range_full) / (range_zero - range_full)) as f32;
            1.0 - t * 0.97
        };
        let base_shooter_gravity = (my_off_three * 0.78 + my_off_hot * 0.22).clamp(0.20, 1.0);
        let shooter_gravity = (base_shooter_gravity * range_factor).clamp(0.02, 1.0);

        let is_on_ball = has_handler && handler_slot == my_off_slot;
        let handler_is_driving = has_handler
            && (belief.actors[handler_slot].action_cue == PlayerActionState::Drive as u8
                || belief.actors[handler_slot].signal_cue == PublicCue::AttackRim as u8);
        let handler_calling_screen =
            has_handler && belief.actors[handler_slot].signal_cue == PublicCue::CallScreen as u8;
        let handler_screen_target = if handler_calling_screen {
            belief.actors[handler_slot].signal_target_slot
        } else {
            0xFF
        };
        let my_off_slip_or_roll =
            my_off_belief.active && my_off_belief.signal_cue == PublicCue::SlipOrRoll as u8;
        let any_roller_visible = (0..5).any(|o_pos| {
            let o_slot = off_idx * 5 + o_pos;
            belief.actors[o_slot].active
                && belief.actors[o_slot].signal_cue == PublicCue::SlipOrRoll as u8
        });
        let handler_is_shooting =
            has_handler && is_shooting_action_cue(belief.actors[handler_slot].action_cue);

        // 公开球探对手三分威胁（供"放谁协防"决策，0-alloc）
        let mut off_three_attrs = [0.68_f32; 5];
        for (o_pos, three_slot) in off_three_attrs.iter_mut().enumerate() {
            let r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
            if r != ROSTER_IDX_NONE {
                *three_slot = f32::from(
                    self.teams[off_idx].players[usize::from(r) % 15].attributes
                        [AttrIdx::ThreePoint],
                ) / 99.0;
            }
        }
        // 去中心化动态防守壳层分类（纯基于 WorldBelief、CourtGeometry、公开球探属性与己方 matchups，0-alloc、Home/Away 对称）
        let shell = classify_defensive_shell_resolved(
            belief,
            &self.geom,
            slot,
            off_idx,
            def_idx,
            rim_xy,
            attack_dir,
            &eff_matchups,
            eff_on_ball_pos,
            &self.coach_intents[def_idx].def_roles,
            &off_three_attrs,
            handler_xy,
            has_handler,
            handler_slot,
            handler_is_driving,
            any_roller_visible,
            ShellRole::from_u8(harness.prev_shell_role),
        );

        let sc_ds = self
            .state
            .shot_clock_ds
            .unwrap_or(self.state.game_clock_ds.min(240));
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let def_lineup = &self.state.team_states[def_idx].active_lineup_slots;
        let def_roster = &self.teams[def_idx].players;

        // 防守对称 EPV 阅读：用与进攻方同源的 `eval_belief_shot_epv` 评估持球人与自己对位人的即时出手威胁（0-alloc）
        let handler_shot_epv = if has_handler {
            let h_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
            let h_r = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            if h_dist_rim < 11.5 && h_r != ROSTER_IDX_NONE {
                let h_snap = &self.teams[off_idx].players[usize::from(h_r) % 15];
                let h_b = &belief.actors[handler_slot];
                eval_belief_shot_epv(
                    &self.geom,
                    &self.tunables,
                    &self.badges,
                    self.shot_kinematics.as_ref(),
                    belief,
                    def_lineup,
                    def_roster,
                    def_idx,
                    h_snap,
                    handler_xy,
                    h_b.vel_xy,
                    h_b.facing_rad,
                    attack_dir,
                    false,
                    false,
                    0.32,
                    0.0,
                    0.0,
                    0.0,
                    false,
                )
                .epv_pts
            } else {
                0.0
            }
        } else {
            0.0
        };

        let my_off_shot_epv = if is_on_ball {
            handler_shot_epv
        } else if my_off_belief.active && my_off_dist_rim < 11.5 && my_off_r != ROSTER_IDX_NONE {
            let o_snap = &self.teams[off_idx].players[usize::from(my_off_r) % 15];
            eval_belief_shot_epv(
                &self.geom,
                &self.tunables,
                &self.badges,
                self.shot_kinematics.as_ref(),
                belief,
                def_lineup,
                def_roster,
                def_idx,
                o_snap,
                my_off_xy,
                my_off_belief.vel_xy,
                libm::atan2(rim_xy.1 - my_off_xy[1], rim_xy.0 - my_off_xy[0]),
                attack_dir,
                true,
                false,
                0.42,
                0.0,
                0.0,
                0.10,
                false,
            )
            .epv_pts
        } else {
            0.0
        };

        DefenseCtx {
            slot,
            roster,
            off_idx,
            def_idx,
            pos_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            my_off_slot,
            my_off_xy,
            shooter_gravity,
            handler_slot,
            has_handler,
            is_on_ball,
            handler_xy,
            handler_is_driving,
            handler_calling_screen,
            handler_screen_target,
            my_off_slip_or_roll,
            any_roller_visible,
            handler_is_shooting,
            eff_matchups,
            shell,
            adv,
            handler_shot_epv,
            my_off_shot_epv,
        }
    }

    fn push_defense_contest_shot(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let mem = &harness.memory;
        let my_off_belief = &belief.actors[ctx.my_off_slot];

        let my_off_shooting =
            my_off_belief.active && is_shooting_action_cue(my_off_belief.action_cue);
        if my_off_shooting || (ctx.is_on_ball && ctx.handler_is_shooting) {
            let d = libm::hypot(
                ctx.my_off_xy[0] - ctx.my_xy[0],
                ctx.my_off_xy[1] - ctx.my_xy[1],
            );
            if d < 3.5 {
                let dx = ctx.my_xy[0] - ctx.my_off_xy[0];
                let dy = ctx.my_xy[1] - ctx.my_off_xy[1];
                let inv = 1.0 / d.max(0.1);
                let def_spd = libm::hypot(
                    belief.actors[ctx.slot].vel_xy[0],
                    belief.actors[ctx.slot].vel_xy[1],
                );
                let contest_r = if def_spd > 0.5 || d > 0.90 {
                    (d * 0.45).min(0.85)
                } else {
                    0.85
                };
                let (cx, cy) = ctx.nav_bounds.clamp(
                    ctx.my_off_xy[0] + dx * inv * contest_r,
                    ctx.my_off_xy[1] + dy * inv * contest_r,
                );
                let contest_xy = [cx, cy];
                let shot_threat_epv = if ctx.is_on_ball {
                    ctx.handler_shot_epv
                } else {
                    ctx.my_off_shot_epv
                }
                .max(HALFCOURT_BASE_EPV * 0.85);
                let late_clock_contest_bonus = if ctx.adv.situation == CourtSituation::LateClock {
                    0.16_f32
                } else {
                    ctx.adv.clock_urgency * 0.08
                };
                out.push(Affordance {
                    kind: IntentKind::ContestShot,
                    target_slot: ctx.my_off_slot as u8,
                    target_xy: contest_xy,
                    expected_value: shot_threat_epv + 0.32 + late_clock_contest_bonus
                        - mem.foul_trouble_caution * 0.18,
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: mem.foul_trouble_caution * 0.22,
                    commit_ticks: 3,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::SHOT_RELEASED,
                });
            }
        }
    }

    fn push_defense_intentional_foul(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        if !(self.state.team_states[ctx.def_idx].intentional_foul_mode && ctx.has_handler) {
            return;
        }
        let belief = &self.player_harnesses[ctx.slot].belief;
        let hack_pos = self.hack_target_slot(ctx.def_idx, self.teams[ctx.off_idx].team_id.as_str());
        let target_off_slot = hack_pos
            .map(|p| ctx.off_idx * 5 + p)
            .unwrap_or(ctx.handler_slot);
        if ctx.my_off_slot == target_off_slot
            && target_off_slot < 10
            && belief.actors[target_off_slot].active
        {
            let raw_txy = belief.actors[target_off_slot].pos_xy;
            let dx = raw_txy[0] - ctx.my_xy[0];
            let dy = raw_txy[1] - ctx.my_xy[1];
            let d = libm::hypot(dx, dy);
            let txy = if d > 0.05 && d < 1.8 {
                let ext = 1.5 / d;
                [raw_txy[0] + dx * ext, raw_txy[1] + dy * ext]
            } else {
                raw_txy
            };
            out.push(Affordance {
                kind: IntentKind::GuardBall,
                target_slot: target_off_slot as u8,
                target_xy: txy,
                expected_value: BASE_POSS_EPV * 2.0,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.0,
                commit_ticks: 2,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
        }
    }

    fn push_defense_pass_flight_closeout(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        let belief = &self.player_harnesses[ctx.slot].belief;
        if !(belief.ball.in_flight && !belief.ball.is_shot) {
            return;
        }
        let bpos = belief.ball.pos_xy;
        let bvel = belief.ball.vel_xy;
        let bspd = libm::hypot(bvel[0], bvel[1]);
        if bspd <= 2.0 {
            return;
        }
        let bux = bvel[0] / bspd;
        let buy = bvel[1] / bspd;
        let max_ray_len = bspd * 0.9;
        let mut est_recv_slot: Option<usize> = None;
        let mut best_ray_score = f64::INFINITY;
        let mut target_xy = {
            let (ex, ey) = ctx
                .nav_bounds
                .clamp(bpos[0] + bvel[0] * 0.35, bpos[1] + bvel[1] * 0.35);
            [ex, ey]
        };
        for o_pos in 0..5 {
            let o_slot = ctx.off_idx * 5 + o_pos;
            if !belief.actors[o_slot].active {
                continue;
            }
            let oxy = belief.actors[o_slot].pos_xy;
            let dx = oxy[0] - bpos[0];
            let dy = oxy[1] - bpos[1];
            let along = dx * bux + dy * buy;
            let perp = libm::fabs(dx * buy - dy * bux);
            if along > 0.0 && along < max_ray_len && perp < 1.6 {
                let ray_score = perp * 2.5 + along * 0.12;
                if ray_score < best_ray_score {
                    best_ray_score = ray_score;
                    est_recv_slot = Some(o_slot);
                    let (rx, ry) = ctx.nav_bounds.clamp(oxy[0], oxy[1]);
                    target_xy = [rx, ry];
                }
            }
        }

        let my_d_est = libm::hypot(target_xy[0] - ctx.my_xy[0], target_xy[1] - ctx.my_xy[1]);
        // 去中心化单一主扑防者共识（0-alloc、严格全序、零距离死区、180° 主客对称）：
        // 全部 5 名防守人按同一公开运动学 ETA（对位人含 0.12s 职责连续性优先）选出唯一 1 名扑防人，
        // 杜绝多人同时扑向同一接球点；若更快队友替原对位人扑防，原对位人自动 X-Out 轮转补防该队友空出的进攻人。
        if my_d_est < 10.5 {
            let mut min_other_def_to_target = 99.0_f64;
            let mut best_responder_pos: Option<usize> = None;
            let mut best_responder_eta = f64::INFINITY;
            for d_pos in 0..5 {
                let d_slot = ctx.def_idx * 5 + d_pos;
                if !belief.actors[d_slot].active {
                    continue;
                }
                let ds = &belief.actors[d_slot];
                let td_target =
                    libm::hypot(target_xy[0] - ds.pos_xy[0], target_xy[1] - ds.pos_xy[1]);
                if d_slot != ctx.slot && td_target < min_other_def_to_target {
                    min_other_def_to_target = td_target;
                }
                let d_r = self.state.team_states[ctx.def_idx].active_lineup_slots[d_pos];
                let (d_spd, d_acc) = if d_r != ROSTER_IDX_NONE {
                    let dsnap = &self.teams[ctx.def_idx].players[usize::from(d_r) % 15];
                    (
                        crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                            &self.tunables,
                            dsnap,
                        )
                        .max(4.5),
                        crate::world_physics::ground_decel_mps2(
                            dsnap.attributes[AttrIdx::Acceleration],
                            dsnap.physical.weight_kg,
                        ),
                    )
                } else {
                    (6.5, 7.5)
                };
                let mut eta =
                    kinematic_arrival_time_s(ds.pos_xy, ds.vel_xy, target_xy, d_spd, d_acc);
                let d_matchup_slot = ctx.off_idx * 5 + usize::from(ctx.eff_matchups[d_pos]).min(4);
                if est_recv_slot == Some(d_matchup_slot) {
                    // 职责连续性优先：运动学耗时相近时由原对位人自己回扑，避免无谓乱换对位
                    eta = (eta - 0.12).max(0.0);
                }
                // 严格全序（1e-9 容差内按 d_pos 破平），数学上保证全队最多 1 人赢得扑防权
                if eta + 1.0e-9 < best_responder_eta {
                    best_responder_eta = eta;
                    best_responder_pos = Some(d_pos);
                }
            }

            let landing_unguarded = min_other_def_to_target >= 1.65;
            if landing_unguarded && best_responder_pos == Some(ctx.pos_idx) {
                out.push(Affordance {
                    kind: IntentKind::RotateCloseout,
                    target_slot: est_recv_slot.map_or(0xFF, |s| s as u8),
                    target_xy,
                    expected_value: BASE_POSS_EPV * 0.85
                        + (10.5 - my_d_est as f32).max(0.0) * 0.035,
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: 0.06,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            } else if landing_unguarded && est_recv_slot == Some(ctx.my_off_slot) {
                if let Some(resp_pos) = best_responder_pos.filter(|&rp| rp != ctx.pos_idx) {
                // X-Out 二线轮转：我的对位人正在接球且更快队友已替我扑防，我顺势轮转接管该队友空出的进攻人
                let vac_off_pos = usize::from(ctx.eff_matchups[resp_pos]).min(4);
                let vac_off_slot = ctx.off_idx * 5 + vac_off_pos;
                if belief.actors[vac_off_slot].active && Some(vac_off_slot) != est_recv_slot {
                    let vxy = belief.actors[vac_off_slot].pos_xy;
                    let rx = ctx.rim_xy.0 - vxy[0];
                    let ry = ctx.rim_xy.1 - vxy[1];
                    let rl = libm::hypot(rx, ry).max(0.2);
                    let (xout_x, xout_y) = ctx.nav_bounds.clamp(
                        vxy[0] + (rx / rl) * 0.95,
                        vxy[1] + (ry / rl) * 0.95,
                    );
                    out.push(Affordance {
                        kind: IntentKind::RotateCloseout,
                        target_slot: vac_off_slot as u8,
                        target_xy: [xout_x, xout_y],
                        expected_value: BASE_POSS_EPV * 0.80,
                        spacing_value: 0.0,
                        coach_alignment: 0.0,
                        risk_cost: 0.05,
                        commit_ticks: 4,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::SHOT_RELEASED
                            | abort_flags::ARRIVED_TARGET,
                    });
                }
                }
            }
        }
    }

    fn push_defense_on_ball_and_pnr(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        let belief = &self.player_harnesses[ctx.slot].belief;
        let coach = &self.coach_intents[ctx.def_idx];
        let my_off_belief = &belief.actors[ctx.my_off_slot];

        let handler_gathered_pre = my_off_belief.dribble_gathered;
        let h_spd = libm::hypot(my_off_belief.vel_xy[0], my_off_belief.vel_xy[1]);
        let cur_to_rim = libm::hypot(
            ctx.rim_xy.0 - ctx.my_off_xy[0],
            ctx.rim_xy.1 - ctx.my_off_xy[1],
        );
        // 基于滤波观测速度的有限预判（受防守球商调节，变向时自然因视觉相位滞后而过冲）
        let def_snap = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
        let def_read = (0.5 * f64::from(def_snap.attributes[AttrIdx::PerimeterDefense])
            + 0.5 * f64::from(def_snap.attributes[AttrIdx::HelpDefenseIq]))
            / 99.0;
        let max_lead = 0.14 + 0.08 * def_read.clamp(0.0, 1.0);
        let t_lead = if !handler_gathered_pre && h_spd > 1.2 {
            max_lead.min((cur_to_rim * 0.40) / (h_spd + 2.0))
        } else {
            0.0
        };
        let lead_off_x = ctx.my_off_xy[0] + my_off_belief.vel_xy[0] * t_lead;
        let lead_off_y = ctx.my_off_xy[1] + my_off_belief.vel_xy[1] * t_lead;
        let to_rim_x = ctx.rim_xy.0 - lead_off_x;
        let to_rim_y = ctx.rim_xy.1 - lead_off_y;
        let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
        let ux = to_rim_x / to_rim_len;
        let uy = to_rim_y / to_rim_len;

        let own_in_bonus = crate::rules::is_team_in_bonus(
            &self.state.team_states[ctx.def_idx],
            self.state.quarter,
            self.state.game_clock_ds,
            &self.ruleset.fouls,
            1,
        );
        let handler_gathered = my_off_belief.dribble_gathered;
        let my_player = &self.state.players[usize::from(ctx.roster)];
        let my_fatigue = player_fatigue(my_player, &self.tunables);
        let my_burst = my_player.burst_energy;
        let foul_caution = self.player_harnesses[ctx.slot].memory.foul_trouble_caution;

        // M11 持球战术卡位（Shading）：沿垂直于 (ux, uy) 的边线切向施加偏移（严格 180° 旋转对称）
        let (shade_x, shade_y) = if !handler_gathered && libm::fabs(ctx.my_off_xy[1]) > 2.2 {
            let side = if ctx.my_off_xy[1] >= 0.0 { 1.0 } else { -1.0 };
            let (tx, ty) = (ctx.attack_dir * side * -uy, ctx.attack_dir * side * ux);
            let shade_mag = if coach.pnr_blitz_bias >= 0.55
                || (coach.perimeter_pressure >= 0.72 && coach.pnr_drop_bias < 0.52)
            {
                -0.26
            } else if coach.pnr_drop_bias >= 0.52 {
                0.22
            } else {
                0.0
            };
            (tx * shade_mag, ty * shade_mag)
        } else {
            (0.0, 0.0)
        };

        // 5v5 统一零和 EPV + 物理体能机会成本 + 犯规风险：
        // 在 4 种物理防守站位间反事实博弈（紧逼施压 / 标准一臂防突 / 沉退放投缓冲 / 三分线外一步封路）：
        // - 持球人远离射程（半场/Logo）时，贴身逼抢既压不低本就趋零的投篮 EPV，又放大第一步被过风险与体能消耗，
        //   防守人自然涌现“站在三分线外一步封住突破轴线、以逸待劳”；
        // - 面对三分线上的顶级持球射手或已停球（gathered）持球人，紧逼带来的投篮/传球压制收益自然胜出；
        // - 面对非射手或防守人疲劳时，适度缓冲防突并节省体力自然胜出（零硬编码规则）。
        let off_lineup = &self.state.team_states[ctx.off_idx].active_lineup_slots;
        let def_lineup = &self.state.team_states[ctx.def_idx].active_lineup_slots;
        let off_players = &self.teams[ctx.off_idx].players;
        let def_players = &self.teams[ctx.def_idx].players;
        let base_state = build_tactical_state_view(
            belief,
            ctx.off_idx,
            ctx.def_idx,
            ctx.has_handler,
            ctx.handler_slot % 5,
            ctx.rim_xy,
            ctx.attack_dir,
            self.state.shot_clock_ds.unwrap_or(self.state.game_clock_ds),
        );
        let mut cur_settled = base_state;
        cur_settled.def_vel[ctx.pos_idx] = [0.0, 0.0];
        let v_current = eval_offensive_state_epv(
            &self.geom,
            &cur_settled,
            off_lineup,
            off_players,
            def_lineup,
            def_players,
        )
        .v_total;

        let arc_wall_rim_d = self.geom.three_arc_radius_m + 0.85;
        let arc_wall_gap = if to_rim_len > arc_wall_rim_d + 0.35 {
            (to_rim_len - arc_wall_rim_d).min(to_rim_len * 0.78)
        } else {
            (2.25_f64).min(to_rim_len * 0.72)
        };
        let stance_specs: [(f64, f64, f64, f32); 4] = [
            // (gap_m, shade_scale, effort_intensity, pressure_sign)
            ((0.84_f64).min(to_rim_len * 0.72), 1.0, 0.88, 1.0),
            ((1.48_f64).min(to_rim_len * 0.72), 1.0, 0.45, 0.15),
            ((2.28_f64).min(to_rim_len * 0.72), 0.5, 0.22, -0.55),
            (arc_wall_gap, 0.35, 0.12, -0.85),
        ];
        let perim_delta = coach.perimeter_pressure - 0.5;
        let mut guard_xy = ctx.my_xy;
        let mut best_v_cand = v_current;
        let mut best_stance_risk = 0.05_f32;
        let mut best_total_loss = f64::INFINITY;

        for &(gap, shade_w, intensity, press_sign) in &stance_specs {
            let (cx, cy) = ctx.nav_bounds.clamp(
                lead_off_x + ux * gap + shade_x * shade_w,
                lead_off_y + uy * gap + shade_y * shade_w,
            );
            let cand_xy = [cx, cy];
            let mut s = base_state;
            s.def_xy[ctx.pos_idx] = cand_xy;
            s.def_vel[ctx.pos_idx] = [0.0, 0.0];
            let v_cand = eval_offensive_state_epv(
                &self.geom,
                &s,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total;

            let move_dist = libm::hypot(cand_xy[0] - ctx.my_xy[0], cand_xy[1] - ctx.my_xy[1]);
            // 停球（gathered）时对手无活球变向威胁，逼抢的横向滑步耗能与犯规暴露显著下降
            let eff_intensity = if handler_gathered {
                intensity * 0.50
            } else {
                intensity
            };
            let energy_cost = eval_action_energy_cost_pts(
                my_fatigue,
                my_burst,
                move_dist,
                eff_intensity,
                ctx.adv.clock_urgency,
            );
            let tight_press_frac = ((1.22 - gap) / 0.45).clamp(0.0, 1.0) as f32;
            let foul_risk = if handler_gathered {
                tight_press_frac * 0.015 * (1.0 + foul_caution)
            } else {
                tight_press_frac
                    * (0.032 + if own_in_bonus { 0.025 } else { 0.0 } + foul_caution * 0.04)
            };
            let coach_nudge = perim_delta * press_sign * 0.07;
            let stance_risk = 0.02 + energy_cost + foul_risk;
            let total_loss = v_cand + f64::from(stance_risk) - f64::from(coach_nudge);
            if total_loss + 1.0e-9 < best_total_loss {
                best_total_loss = total_loss;
                guard_xy = cand_xy;
                best_v_cand = v_cand;
                best_stance_risk = stance_risk;
            }
        }
        // 先检测持球人身边是否有真实掩护者（仅通过 WorldBelief 可见姿态、呼叫信号与阻挡几何）
        let mut screen_xy_opt: Option<(u8, [f64; 2])> = None;
        let to_h_x = ctx.my_off_xy[0] - ctx.my_xy[0];
        let to_h_y = ctx.my_off_xy[1] - ctx.my_xy[1];
        let d_me_to_h = libm::hypot(to_h_x, to_h_y);
        for o_pos in 0..5 {
            let o_slot = ctx.off_idx * 5 + o_pos;
            if o_slot == ctx.my_off_slot || !belief.actors[o_slot].active {
                continue;
            }
            let os = &belief.actors[o_slot];
            let d_to_h = libm::hypot(
                os.pos_xy[0] - ctx.my_off_xy[0],
                os.pos_xy[1] - ctx.my_off_xy[1],
            );
            let d_to_me = libm::hypot(os.pos_xy[0] - ctx.my_xy[0], os.pos_xy[1] - ctx.my_xy[1]);
            let o_spd = libm::hypot(os.vel_xy[0], os.vel_xy[1]);
            // 1. 显式掩护姿态（SetScreen）且确实位于持球人/主防人近区（避免远端无球掩护误触发持球绕掩护）
            let active_set_screen = os.action_cue == PlayerActionState::SetScreen as u8
                && d_to_h < 3.6
                && d_to_me < 4.2;
            // 2. 持球人显式呼叫该队友上来掩护（CallScreen），仅在掩护人逼近近身区间时启动绕掩护准备
            let called_screener_approaching = ctx.handler_calling_screen
                && ctx.handler_screen_target == o_slot as u8
                && d_to_h < 2.3
                && d_to_me < 2.8;
            // 3. 非呼叫式临时身体挡人（brush screen）：仅当静止站定的进攻队友物理上位于主防人与持球人连线之间
            let planted_in_path =
                if d_to_h < 1.8 && d_to_me < 1.35 && o_spd < 1.0 && d_me_to_h > 0.3 {
                    let rel_x = os.pos_xy[0] - ctx.my_xy[0];
                    let rel_y = os.pos_xy[1] - ctx.my_xy[1];
                    let proj = (rel_x * to_h_x + rel_y * to_h_y) / d_me_to_h;
                    let perp = libm::fabs(rel_x * to_h_y - rel_y * to_h_x) / d_me_to_h;
                    proj > 0.10 && proj < d_me_to_h + 0.25 && perp < 0.72
                } else {
                    false
                };
            if active_set_screen || called_screener_approaching || planted_in_path {
                screen_xy_opt = Some((o_slot as u8, os.pos_xy));
                break;
            }
        }

        // 若掩护人已就位，硬顶常规 GuardBall 会撞墙失位，存在真实掩护碰撞代价
        let screen_collision_risk = if screen_xy_opt.is_some() {
            0.42_f32
        } else {
            0.0
        };
        let onball_epv_gain = ((v_current - best_v_cand) as f32 * 0.45).clamp(-0.18, 0.22);
        out.push(Affordance {
            kind: IntentKind::GuardBall,
            target_slot: ctx.my_off_slot as u8,
            target_xy: guard_xy,
            expected_value: (BASE_POSS_EPV * 0.86 + onball_epv_gain).max(0.10),
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: best_stance_risk + screen_collision_risk,
            commit_ticks: 6,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::SHOT_WINDUP
                | abort_flags::SHOT_RELEASED
                | abort_flags::SCREEN_CONTACT,
        });

        if let Some((scr_slot, scr_xy)) = screen_xy_opt {
            // M61: 实时 0-alloc 求值己方 pnr_rules 条件规则（Drop / Switch / Blitz / Ice / HighShowAndRecover）
            let scr_pos = usize::from(scr_slot) % 5;
            let base_m = self.state.defense_plans[ctx.def_idx].matchups();
            let scr_def_pos = (0..5)
                .find(|&d_pos| usize::from(ctx.eff_matchups[d_pos]).min(4) == scr_pos)
                .unwrap_or(ctx.pos_idx);
            let handler_roster =
                self.state.team_states[ctx.off_idx].active_lineup_slots[ctx.my_off_slot % 5];
            let screener_roster = self.state.team_states[ctx.off_idx].active_lineup_slots[scr_pos];
            let scr_def_roster =
                self.state.team_states[ctx.def_idx].active_lineup_slots[scr_def_pos];
            let (resolved_cov, on_ball_action, _help_rule) = if handler_roster != ROSTER_IDX_NONE
                && screener_roster != ROSTER_IDX_NONE
                && scr_def_roster != ROSTER_IDX_NONE
            {
                self.resolve_live_pnr_coverage(
                    ctx.def_idx,
                    ctx.off_idx,
                    handler_roster,
                    screener_roster,
                    ctx.roster,
                    scr_def_roster,
                )
            } else {
                (crate::enums::PnrCoverageKind::Drop, 1, 0)
            };

            let (over_align, under_align, switch_cov_align) = match resolved_cov {
                crate::enums::PnrCoverageKind::Switch => (-0.06_f32, -0.18_f32, 0.28_f32),
                crate::enums::PnrCoverageKind::Drop => {
                    if on_ball_action == 0 {
                        (0.02_f32, 0.22_f32, -0.24_f32)
                    } else {
                        (0.22_f32, -0.04_f32, -0.24_f32)
                    }
                }
                crate::enums::PnrCoverageKind::Ice => (0.24_f32, -0.10_f32, -0.22_f32),
                crate::enums::PnrCoverageKind::Blitz => (0.26_f32, -0.22_f32, -0.26_f32),
                crate::enums::PnrCoverageKind::HighShowAndRecover => {
                    (0.24_f32, -0.12_f32, -0.18_f32)
                }
            };

            // 挡拆三选一：FightOverScreen（高侧贴持球人挤过）vs GoUnderScreen（低侧绕掩护篮筐侧）vs SwitchAssign（换防）
            let sh_x = ctx.my_off_xy[0] - scr_xy[0];
            let sh_y = ctx.my_off_xy[1] - scr_xy[1];
            let sh_len = libm::hypot(sh_x, sh_y).max(0.25);
            let high_ux = sh_x / sh_len;
            let high_uy = sh_y / sh_len;
            // Ice 强制挤向边线（y==0 时按 attack_dir 破平保证严格 180° 对称）
            let ice_shade_y = if resolved_cov == crate::enums::PnrCoverageKind::Ice {
                let side_sign = if ctx.my_off_xy[1] > 0.0
                    || (ctx.my_off_xy[1] == 0.0 && ctx.attack_dir > 0.0)
                {
                    1.0
                } else {
                    -1.0
                };
                -0.45 * side_sign
            } else {
                0.0
            };
            let (ox, oy) = ctx.nav_bounds.clamp(
                ctx.my_off_xy[0] + ux * 0.72,
                ctx.my_off_xy[1] + uy * 0.72 + ice_shade_y,
            );
            let over_xy = [ox, oy];
            let (ux_p, uy_p) = ctx.nav_bounds.clamp(
                scr_xy[0] + ux * 1.18 - high_ux * 0.32,
                scr_xy[1] + uy * 1.18 - high_uy * 0.32,
            );
            let under_xy = [ux_p, uy_p];
            let screen_cue_readiness = if ctx.handler_calling_screen {
                0.08_f32
            } else {
                0.0
            };
            let late_clock_over_bias = if ctx.adv.situation == CourtSituation::LateClock {
                0.14_f32
            } else {
                0.0_f32
            };
            out.push(Affordance {
                kind: IntentKind::FightOverScreen,
                target_slot: ctx.my_off_slot as u8,
                target_xy: over_xy,
                expected_value: HALFCOURT_BASE_EPV * 0.88
                    + ctx.shooter_gravity * 0.44
                    + screen_cue_readiness
                    + late_clock_over_bias,
                spacing_value: 0.0,
                coach_alignment: over_align,
                risk_cost: 0.08
                    + eval_action_energy_cost_pts(
                        my_fatigue,
                        my_burst,
                        libm::hypot(over_xy[0] - ctx.my_xy[0], over_xy[1] - ctx.my_xy[1]),
                        0.92,
                        ctx.adv.clock_urgency,
                    )
                    + if own_in_bonus { 0.06 } else { 0.0 },
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_WINDUP
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
            out.push(Affordance {
                kind: IntentKind::GoUnderScreen,
                target_slot: ctx.my_off_slot as u8,
                target_xy: under_xy,
                expected_value: HALFCOURT_BASE_EPV * 0.86
                    + (1.0 - ctx.shooter_gravity) * 0.48
                    + screen_cue_readiness,
                spacing_value: 0.0,
                coach_alignment: under_align,
                risk_cost: ctx.shooter_gravity * 0.30
                    + late_clock_over_bias
                    + eval_action_energy_cost_pts(
                        my_fatigue,
                        my_burst,
                        libm::hypot(under_xy[0] - ctx.my_xy[0], under_xy[1] - ctx.my_xy[1]),
                        0.38,
                        ctx.adv.clock_urgency,
                    ),
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_WINDUP
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
            let scr_d_to_h =
                libm::hypot(scr_xy[0] - ctx.my_off_xy[0], scr_xy[1] - ctx.my_off_xy[1]);
            let scr_def_close = ctx.eff_matchups == base_m && {
                let ds = ctx.def_idx * 5 + scr_def_pos;
                belief.actors[ds].active
                    && libm::hypot(
                        belief.actors[ds].pos_xy[0] - ctx.my_off_xy[0],
                        belief.actors[ds].pos_xy[1] - ctx.my_off_xy[1],
                    ) < 2.7
            };
            let my_d_to_scr = libm::hypot(ctx.my_xy[0] - scr_xy[0], ctx.my_xy[1] - scr_xy[1]);
            let sw_height_ok = if screener_roster != ROSTER_IDX_NONE {
                let scr_h = self.teams[ctx.off_idx].players[usize::from(screener_roster) % 15]
                    .physical
                    .height_cm;
                let my_h = self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15]
                    .physical
                    .height_cm;
                (scr_h - my_h).abs() <= f64::from(coach.switch_max_height_diff_cm) + 2.0
            } else {
                true
            };
            let sw_pair_mask = (1u8 << (ctx.my_off_slot % 5)) | (1u8 << scr_pos);
            let sw_h = &self.player_harnesses[ctx.slot];
            let scr_planted_now = belief.actors[usize::from(scr_slot)].action_cue
                == PlayerActionState::SetScreen as u8;
            let sw_cd_ticks = if scr_planted_now { 25 } else { 10 };
            let sw_on_cooldown = sw_h.last_switch_pair_mask == sw_pair_mask
                && self.state.sim_tick.saturating_sub(sw_h.last_switch_tick) < sw_cd_ticks;
            if scr_d_to_h < 2.3
                && my_d_to_scr < 2.7
                && scr_def_close
                && !sw_on_cooldown
                && sw_height_ok
            {
                out.push(Affordance {
                    kind: IntentKind::SwitchAssign,
                    target_slot: scr_slot,
                    target_xy: {
                        let (sx, sy) = ctx
                            .nav_bounds
                            .clamp(scr_xy[0] + ux * 0.95, scr_xy[1] + uy * 0.95);
                        [sx, sy]
                    },
                    expected_value: BASE_POSS_EPV * 0.80
                        + ctx.shooter_gravity * 0.24
                        + screen_cue_readiness,
                    spacing_value: 0.0,
                    coach_alignment: switch_cov_align,
                    risk_cost: 0.08
                        + eval_action_energy_cost_pts(
                            my_fatigue,
                            my_burst,
                            my_d_to_scr,
                            0.45,
                            ctx.adv.clock_urgency,
                        ),
                    commit_ticks: 5,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_WINDUP
                        | abort_flags::SHOT_RELEASED,
                });
            }
        }
    }

    fn push_defense_off_ball_shell(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[ctx.def_idx];
        let my_off_belief = &belief.actors[ctx.my_off_slot];

        // 4. 无球防守“阅读进攻”闭环：每名无球防守人均基于自身 WorldBelief 中的对位速度与防守球商
        //    前瞻预判对位人的跑位/外弹/底角拉空趋势（高球商/清晰视野最高预判 0.30s，低球商 0.10s，视野过期 staleness_ticks>=4 时退化为 0.0s），
        //    避免无掩护状态下因只追历史坐标而无端失位。
        let def_snap_ob = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
        let def_read_iq = (0.55 * f64::from(def_snap_ob.attributes[AttrIdx::HelpDefenseIq])
            + 0.45 * f64::from(def_snap_ob.attributes[AttrIdx::PerimeterDefense]))
            / 99.0;
        let off_fresh = (1.0 - f64::from(my_off_belief.staleness_ticks) * 0.25).clamp(0.0, 1.0);
        let off_spd = libm::hypot(my_off_belief.vel_xy[0], my_off_belief.vel_xy[1]);
        let off_t_lead = if my_off_belief.active && off_spd > 0.6 {
            (0.10 + 0.20 * def_read_iq.clamp(0.0, 1.0)) * off_fresh
        } else {
            0.0
        };
        let (off_lead_x, off_lead_y) = ctx.nav_bounds.clamp(
            ctx.my_off_xy[0] + my_off_belief.vel_xy[0] * off_t_lead,
            ctx.my_off_xy[1] + my_off_belief.vel_xy[1] * off_t_lead,
        );

        let to_rim_len = libm::hypot(ctx.rim_xy.0 - off_lead_x, ctx.rim_xy.1 - off_lead_y).max(0.2);
        let handler_dist_rim_ob = libm::hypot(
            ctx.rim_xy.0 - ctx.handler_xy[0],
            ctx.rim_xy.1 - ctx.handler_xy[1],
        );
        let dist_off_to_ball = libm::hypot(
            off_lead_x - ctx.handler_xy[0],
            off_lead_y - ctx.handler_xy[1],
        );
        let own_paint_ds = self.state.players[usize::from(ctx.roster)].paint_timer_ds;

        // 连续失分最小化场（L_def）：用单一连续均衡点取代离散 DenyPass / HelpRim / StuntRecover 乒乓。
        // 无 ARRIVED_TARGET 与 HANDLER_DRIVING 强行打断，防守人随球/突破风险平滑收缩或外扩驻留。
        let eq =
            self.solve_off_ball_defense_equilibrium(ctx, [off_lead_x, off_lead_y], own_paint_ds);
        out.push(Affordance {
            kind: eq.kind,
            target_slot: if matches!(eq.kind, IntentKind::HelpRim | IntentKind::GuardBall) {
                ctx.handler_slot as u8
            } else {
                ctx.my_off_slot as u8
            },
            target_xy: eq.target_xy,
            expected_value: eq.expected_value,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: eq.risk_cost,
            commit_ticks: 6,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED,
        });
        // 当篮下突破威胁活跃且主均衡点未选 HelpRim 时，以同一零和 EPV 评估 HelpRim 候选（含去中心化防扎堆代价）
        if eq.kind != IntentKind::HelpRim && eq.rim_threat_p > 0.30 {
            let help_ev = (HALFCOURT_BASE_EPV * 0.42 + eq.help_saved_epv * 0.95).max(0.05);
            out.push(Affordance {
                kind: IntentKind::HelpRim,
                target_slot: ctx.handler_slot as u8,
                target_xy: eq.help_anchor_xy,
                expected_value: help_ev,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: eq.risk_cost + eq.help_dup_pen,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        }

        // M61 对称挡拆掩护人防守响应：实时求值 pnr_rules，按 Drop/Ice/Blitz/HighShowAndRecover/Switch 执行大个子半边职责
        let guarding_called_screener = ctx.handler_calling_screen
            && my_off_belief.active
            && (ctx.handler_screen_target == ctx.my_off_slot as u8 || dist_off_to_ball < 3.5);
        let guarding_active_screener = ctx.has_handler
            && my_off_belief.active
            && my_off_belief.action_cue == PlayerActionState::SetScreen as u8
            && dist_off_to_ball < 3.6;
        let base_m_ob = self.state.defense_plans[ctx.def_idx].matchups();
        let handler_pos_ob = ctx.handler_slot % 5;
        let handler_def_pos_ob = (0..5)
            .find(|&d_pos| usize::from(ctx.eff_matchups[d_pos]).min(4) == handler_pos_ob)
            .unwrap_or(ctx.pos_idx);
        if guarding_active_screener {
            let handler_roster =
                self.state.team_states[ctx.off_idx].active_lineup_slots[handler_pos_ob];
            let screener_roster =
                self.state.team_states[ctx.off_idx].active_lineup_slots[ctx.my_off_slot % 5];
            let h_def_roster =
                self.state.team_states[ctx.def_idx].active_lineup_slots[handler_def_pos_ob];
            let (resolved_cov_ob, _, _) = if handler_roster != ROSTER_IDX_NONE
                && screener_roster != ROSTER_IDX_NONE
                && h_def_roster != ROSTER_IDX_NONE
            {
                self.resolve_live_pnr_coverage(
                    ctx.def_idx,
                    ctx.off_idx,
                    handler_roster,
                    screener_roster,
                    h_def_roster,
                    ctx.roster,
                )
            } else {
                (crate::enums::PnrCoverageKind::Drop, 1, 0)
            };
            let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
            let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
            let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.25);
            let h_ux = h_to_rim_x / h_to_rim_len;
            let h_uy = h_to_rim_y / h_to_rim_len;
            let d_me_to_h = libm::hypot(
                ctx.my_xy[0] - ctx.handler_xy[0],
                ctx.my_xy[1] - ctx.handler_xy[1],
            );

            match resolved_cov_ob {
                crate::enums::PnrCoverageKind::Blitz => {
                    if d_me_to_h < 4.0 {
                        let (bx, by) = ctx.nav_bounds.clamp(
                            ctx.handler_xy[0] + h_ux * 0.85,
                            ctx.handler_xy[1] + h_uy * 0.85,
                        );
                        out.push(Affordance {
                            kind: IntentKind::GuardBall,
                            target_slot: ctx.handler_slot as u8,
                            target_xy: [bx, by],
                            expected_value: BASE_POSS_EPV * 0.96,
                            spacing_value: 0.0,
                            coach_alignment: 0.26,
                            risk_cost: 0.12,
                            commit_ticks: 3,
                            abort_mask: abort_flags::POSSESSION_CHANGED
                                | abort_flags::BALL_OWNER_CHANGED
                                | abort_flags::PASS_IN_FLIGHT
                                | abort_flags::SHOT_RELEASED,
                        });
                    }
                }
                crate::enums::PnrCoverageKind::HighShowAndRecover => {
                    if d_me_to_h < 4.2 {
                        let (hx, hy) = ctx.nav_bounds.clamp(
                            ctx.my_off_xy[0] + h_ux * 0.95,
                            ctx.my_off_xy[1] + h_uy * 0.95,
                        );
                        out.push(Affordance {
                            kind: IntentKind::StuntRecover,
                            target_slot: ctx.handler_slot as u8,
                            target_xy: [hx, hy],
                            expected_value: BASE_POSS_EPV * 0.92,
                            spacing_value: 0.0,
                            coach_alignment: 0.22,
                            risk_cost: 0.08,
                            commit_ticks: 2,
                            abort_mask: abort_flags::POSSESSION_CHANGED
                                | abort_flags::BALL_OWNER_CHANGED
                                | abort_flags::PASS_IN_FLIGHT
                                | abort_flags::SHOT_RELEASED,
                        });
                    }
                }
                crate::enums::PnrCoverageKind::Drop | crate::enums::PnrCoverageKind::Ice => {
                    // 沉退护筐走廊：Drop 退守持球人与篮筐连线深处 2.4m，Ice 偏向边线封死底线通道
                    let ice_y = if resolved_cov_ob == crate::enums::PnrCoverageKind::Ice {
                        let side_sign = if ctx.handler_xy[1] > 0.0
                            || (ctx.handler_xy[1] == 0.0 && ctx.attack_dir > 0.0)
                        {
                            1.0
                        } else {
                            -1.0
                        };
                        0.75 * side_sign
                    } else {
                        0.0
                    };
                    let (dx, dy) = ctx.nav_bounds.clamp(
                        ctx.my_off_xy[0] + h_ux * 2.40,
                        ctx.my_off_xy[1] + h_uy * 2.40 + ice_y,
                    );
                    out.push(Affordance {
                        kind: IntentKind::HelpRim,
                        target_slot: ctx.my_off_slot as u8,
                        target_xy: [dx, dy],
                        expected_value: BASE_POSS_EPV * 0.90,
                        spacing_value: 0.0,
                        coach_alignment: 0.22,
                        risk_cost: 0.06,
                        commit_ticks: 4,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                }
                crate::enums::PnrCoverageKind::Switch => {
                    let handler_def_close = ctx.eff_matchups == base_m_ob && {
                        let ds = ctx.def_idx * 5 + handler_def_pos_ob;
                        belief.actors[ds].active
                            && libm::hypot(
                                belief.actors[ds].pos_xy[0] - ctx.my_off_xy[0],
                                belief.actors[ds].pos_xy[1] - ctx.my_off_xy[1],
                            ) < 2.7
                    };
                    let sw_pair_mask_ob = (1u8 << (ctx.my_off_slot % 5)) | (1u8 << handler_pos_ob);
                    let sw_on_cooldown_ob = harness.last_switch_pair_mask == sw_pair_mask_ob
                        && self.state.sim_tick.saturating_sub(harness.last_switch_tick) < 25;
                    let sw_height_ok_ob = if handler_roster != ROSTER_IDX_NONE {
                        let h_cm = self.teams[ctx.off_idx].players
                            [usize::from(handler_roster) % 15]
                            .physical
                            .height_cm;
                        let my_cm = self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15]
                            .physical
                            .height_cm;
                        (h_cm - my_cm).abs() <= f64::from(coach.switch_max_height_diff_cm) + 2.0
                    } else {
                        true
                    };
                    if dist_off_to_ball < 2.3
                        && handler_def_close
                        && !sw_on_cooldown_ob
                        && sw_height_ok_ob
                        && d_me_to_h < 2.7
                    {
                        let (swx, swy) = ctx.nav_bounds.clamp(
                            ctx.handler_xy[0] + h_ux * 0.95,
                            ctx.handler_xy[1] + h_uy * 0.95,
                        );
                        out.push(Affordance {
                            kind: IntentKind::SwitchAssign,
                            target_slot: ctx.handler_slot as u8,
                            target_xy: [swx, swy],
                            expected_value: BASE_POSS_EPV * 0.84,
                            spacing_value: 0.0,
                            coach_alignment: 0.26,
                            risk_cost: 0.08,
                            commit_ticks: 5,
                            abort_mask: abort_flags::POSSESSION_CHANGED
                                | abort_flags::BALL_OWNER_CHANGED
                                | abort_flags::SHOT_WINDUP
                                | abort_flags::SHOT_RELEASED,
                        });
                    }
                }
            }
        }

        // M62 换防变种体系：PreSwitch（预换防保护慢速内线）/ ScramSwitch（低位错位抢换）/ PeelSwitch（底线突破剥离换防）
        if ctx.eff_matchups == base_m_ob {
            let my_h_cm = self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15]
                .physical
                .height_cm;
            let my_is_rim_anchor = coach.def_roles[ctx.pos_idx] == crate::DefensiveRole::RimAnchor;
            let mut variant_switch_emitted = false;

            // 1) PreSwitch：在掩护人上提途中、掩护尚未成型前，机动锋线主动与被保护内线无球换防
            if coach.pre_switch_enabled
                && !my_is_rim_anchor
                && ctx.has_handler
                && ctx.handler_calling_screen
                && usize::from(ctx.handler_screen_target) < 10
                && usize::from(ctx.handler_screen_target) / 5 == ctx.off_idx
                && usize::from(ctx.handler_screen_target) != ctx.my_off_slot
            {
                let scr_slot_pre = usize::from(ctx.handler_screen_target);
                let scr_pos_pre = scr_slot_pre % 5;
                if let Some(prot_def_pos) = (0..5)
                    .find(|&dp| usize::from(base_m_ob[dp]).min(4) == scr_pos_pre)
                    .filter(|&dp| dp != ctx.pos_idx)
                {
                    let prot_def_r =
                        self.state.team_states[ctx.def_idx].active_lineup_slots[prot_def_pos];
                    let prot_is_slow_big = coach.def_roles[prot_def_pos]
                        == crate::DefensiveRole::RimAnchor
                        || (prot_def_r != ROSTER_IDX_NONE
                            && self.teams[ctx.def_idx].players[usize::from(prot_def_r) % 15]
                                .attributes[AttrIdx::TopSpeed]
                                < 70);
                    let prot_slot = ctx.def_idx * 5 + prot_def_pos;
                    let pre_pair_mask = (1u8 << (ctx.my_off_slot % 5)) | (1u8 << scr_pos_pre);
                    let pre_cd =
                        (harness.last_switch_pair_mask == pre_pair_mask
                            && self.state.sim_tick.saturating_sub(harness.last_switch_tick) < 25)
                            || (self.player_harnesses[prot_slot].last_switch_pair_mask
                                == pre_pair_mask
                                && self.state.sim_tick.saturating_sub(
                                    self.player_harnesses[prot_slot].last_switch_tick,
                                ) < 25);
                    if prot_is_slow_big
                        && !pre_cd
                        && belief.actors[scr_slot_pre].active
                        && belief.actors[prot_slot].active
                    {
                        let sxy = belief.actors[scr_slot_pre].pos_xy;
                        let pxy = belief.actors[prot_slot].pos_xy;
                        let d_me_prot = libm::hypot(ctx.my_xy[0] - pxy[0], ctx.my_xy[1] - pxy[1]);
                        let d_me_scr = libm::hypot(ctx.my_xy[0] - sxy[0], ctx.my_xy[1] - sxy[1]);
                        let trig_r = f64::from(coach.pre_switch_trigger_radius_m).clamp(1.6, 3.6);
                        if d_me_prot <= trig_r + 1.4 && d_me_scr <= trig_r + 1.6 {
                            let (tx, ty) = ctx.nav_bounds.clamp(sxy[0], sxy[1]);
                            out.push(Affordance {
                                kind: IntentKind::SwitchAssign,
                                target_slot: scr_slot_pre as u8,
                                target_xy: [tx, ty],
                                expected_value: BASE_POSS_EPV * 0.86,
                                spacing_value: 0.0,
                                coach_alignment: 0.24,
                                risk_cost: 0.07,
                                commit_ticks: 4,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::SHOT_RELEASED,
                            });
                            variant_switch_emitted = true;
                        }
                    }
                }
            }

            // 2) ScramSwitch：低位小防大错位时，近侧大个子主动无球抢换解救小个子
            if !variant_switch_emitted && coach.scram_switch_enabled {
                for (other_d, &other_m) in base_m_ob.iter().enumerate() {
                    if other_d == ctx.pos_idx {
                        continue;
                    }
                    let other_off_pos = usize::from(other_m).min(4);
                    let other_off_slot = ctx.off_idx * 5 + other_off_pos;
                    if ctx.has_handler && other_off_slot == ctx.handler_slot {
                        continue;
                    }
                    if !belief.actors[other_off_slot].active {
                        continue;
                    }
                    let oxy = belief.actors[other_off_slot].pos_xy;
                    let off_d_rim = libm::hypot(ctx.rim_xy.0 - oxy[0], ctx.rim_xy.1 - oxy[1]);
                    if off_d_rim >= 4.5 {
                        continue;
                    }
                    let other_d_r =
                        self.state.team_states[ctx.def_idx].active_lineup_slots[other_d];
                    let other_off_r =
                        self.state.team_states[ctx.off_idx].active_lineup_slots[other_off_pos];
                    if other_d_r == ROSTER_IDX_NONE || other_off_r == ROSTER_IDX_NONE {
                        continue;
                    }
                    let small_def_h = self.teams[ctx.def_idx].players[usize::from(other_d_r) % 15]
                        .physical
                        .height_cm;
                    let post_off_h = self.teams[ctx.off_idx].players[usize::from(other_off_r) % 15]
                        .physical
                        .height_cm;
                    let other_d_slot = ctx.def_idx * 5 + other_d;
                    if !belief.actors[other_d_slot].active {
                        continue;
                    }
                    let od_xy = belief.actors[other_d_slot].pos_xy;
                    let d_other_post = libm::hypot(od_xy[0] - oxy[0], od_xy[1] - oxy[1]);
                    let my_off_r = self.state.team_states[ctx.off_idx].active_lineup_slots
                        [ctx.my_off_slot % 5];
                    let my_off_h = if my_off_r != ROSTER_IDX_NONE {
                        self.teams[ctx.off_idx].players[usize::from(my_off_r) % 15]
                            .physical
                            .height_cm
                    } else {
                        0.0
                    };
                    let d_me_post = libm::hypot(ctx.my_xy[0] - oxy[0], ctx.my_xy[1] - oxy[1]);
                    let scram_mask = (1u8 << (ctx.my_off_slot % 5)) | (1u8 << other_off_pos);
                    let scram_cd = (harness.last_switch_pair_mask == scram_mask
                        && self.state.sim_tick.saturating_sub(harness.last_switch_tick) < 25)
                        || (self.player_harnesses[other_d_slot].last_switch_pair_mask
                            == scram_mask
                            && self.state.sim_tick.saturating_sub(
                                self.player_harnesses[other_d_slot].last_switch_tick,
                            ) < 25);
                    if post_off_h - small_def_h >= 12.0
                        && my_h_cm >= small_def_h + 8.0
                        && my_off_h <= post_off_h - 4.0
                        && d_me_post < 3.8
                        && d_other_post < 3.6
                        && !scram_cd
                    {
                        let (tx, ty) = ctx.nav_bounds.clamp(oxy[0], oxy[1]);
                        out.push(Affordance {
                            kind: IntentKind::SwitchAssign,
                            target_slot: other_off_slot as u8,
                            target_xy: [tx, ty],
                            expected_value: BASE_POSS_EPV * 0.88,
                            spacing_value: 0.0,
                            coach_alignment: 0.24,
                            risk_cost: 0.07,
                            commit_ticks: 4,
                            abort_mask: abort_flags::POSSESSION_CHANGED
                                | abort_flags::BALL_OWNER_CHANGED
                                | abort_flags::SHOT_RELEASED,
                        });
                        variant_switch_emitted = true;
                        break;
                    }
                }
            }

            // 3) PeelSwitch：持球人突破过掉主防人冲筐时，近侧协防人主动剥离换防接管持球人
            if !variant_switch_emitted
                && coach.peel_switch_enabled
                && ctx.has_handler
                && ctx.handler_is_driving
                && ctx.shell.handler_beat_primary
                && handler_dist_rim_ob < 5.5
                && to_rim_len > 3.5
            {
                let d_me_to_h = libm::hypot(
                    ctx.my_xy[0] - ctx.handler_xy[0],
                    ctx.my_xy[1] - ctx.handler_xy[1],
                );
                let peel_mask = (1u8 << (ctx.my_off_slot % 5)) | (1u8 << handler_pos_ob);
                let h_def_slot = ctx.def_idx * 5 + handler_def_pos_ob;
                let peel_cd =
                    (harness.last_switch_pair_mask == peel_mask
                        && self.state.sim_tick.saturating_sub(harness.last_switch_tick) < 25)
                        || (self.player_harnesses[h_def_slot].last_switch_pair_mask == peel_mask
                            && self.state.sim_tick.saturating_sub(
                                self.player_harnesses[h_def_slot].last_switch_tick,
                            ) < 25);
                if d_me_to_h < 2.9 && !peel_cd {
                    let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
                    let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
                    let h_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.25);
                    let (px, py) = ctx.nav_bounds.clamp(
                        ctx.handler_xy[0] + (h_to_rim_x / h_len) * 0.85,
                        ctx.handler_xy[1] + (h_to_rim_y / h_len) * 0.85,
                    );
                    out.push(Affordance {
                        kind: IntentKind::SwitchAssign,
                        target_slot: ctx.handler_slot as u8,
                        target_xy: [px, py],
                        expected_value: BASE_POSS_EPV * 0.90,
                        spacing_value: 0.0,
                        coach_alignment: 0.25,
                        risk_cost: 0.09,
                        commit_ticks: 4,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::SHOT_WINDUP
                            | abort_flags::SHOT_RELEASED,
                    });
                }
            }
        }

        // X-Out 轮转与二线补位（Help the Helper）：
        // WeakSidePerimeter 优先一防二劈分弱侧底角与翼侧；若无更近弱侧外线，NailHelper 同步下沉补防底角
        if matches!(
            ctx.shell.role,
            ShellRole::WeakSidePerimeter | ShellRole::NailHelper
        ) && ctx.shell.low_man_collapsed
        {
            if let Some(vac_xy) = ctx.shell.vacated_low_man_off_xy {
                let d_to_vac = libm::hypot(ctx.my_xy[0] - vac_xy[0], ctx.my_xy[1] - vac_xy[1]);
                let closer_xout_mate = (0..5).any(|dp| {
                    dp != ctx.pos_idx && {
                        let ds = ctx.def_idx * 5 + dp;
                        belief.actors[ds].active
                            && libm::hypot(
                                belief.actors[ds].pos_xy[0] - vac_xy[0],
                                belief.actors[ds].pos_xy[1] - vac_xy[1],
                            ) + 0.25
                                < d_to_vac
                            && libm::hypot(
                                belief.actors[ds].pos_xy[0] - ctx.rim_xy.0,
                                belief.actors[ds].pos_xy[1] - ctx.rim_xy.1,
                            ) > 3.65
                    }
                });
                let xout_eligible = !closer_xout_mate
                    && (ctx.shell.role == ShellRole::WeakSidePerimeter || d_to_vac < 6.8);
                if xout_eligible {
                    let (rx, ry) = ctx.nav_bounds.clamp(
                        ctx.my_off_xy[0] * 0.44 + vac_xy[0] * 0.56,
                        ctx.my_off_xy[1] * 0.44 + vac_xy[1] * 0.56,
                    );
                    out.push(Affordance {
                        kind: IntentKind::RotateCloseout,
                        target_slot: 0xFF,
                        target_xy: [rx, ry],
                        expected_value: BASE_POSS_EPV * 0.96,
                        spacing_value: 0.0,
                        coach_alignment: 0.0,
                        risk_cost: ctx.shooter_gravity * ctx.shooter_gravity * 0.18,
                        commit_ticks: 6,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED
                            | abort_flags::ARRIVED_TARGET,
                    });
                }
            }
        }

        // 顺下延续追踪（Roller Tracking）与弱侧 LowMan 收口卡位（Tag the Roller）：
        // 掩护人拆出顺下后，对位大个子沿“顺下人→篮筐”走廊持续护筐截断传球；若对位大个子已失位，弱侧 LowMan 主动内收 Tag 顺下路线。
        if !guarding_active_screener && ctx.my_off_slip_or_roll && my_off_belief.active {
            let my_hw = self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15]
                .physical
                .shoulder_half_width_m();
            let off_r = self.state.team_states[ctx.off_idx].active_lineup_slots[ctx.my_off_slot % 5];
            let off_hw = if off_r != ROSTER_IDX_NONE {
                self.teams[ctx.off_idx].players[usize::from(off_r) % 15]
                    .physical
                    .shoulder_half_width_m()
            } else {
                0.30
            };
            let seal_offset = super::super::chain_physics::roller_seal_offset_m(my_hw, off_hw);
            let r_to_rim_x = ctx.rim_xy.0 - ctx.my_off_xy[0];
            let r_to_rim_y = ctx.rim_xy.1 - ctx.my_off_xy[1];
            let r_to_rim_len = libm::hypot(r_to_rim_x, r_to_rim_y).max(0.25);
            let (tx, ty) = ctx.nav_bounds.clamp(
                ctx.my_off_xy[0] + (r_to_rim_x / r_to_rim_len) * seal_offset,
                ctx.my_off_xy[1] + (r_to_rim_y / r_to_rim_len) * seal_offset,
            );
            out.push(Affordance {
                kind: IntentKind::DenyPass,
                target_slot: ctx.my_off_slot as u8,
                target_xy: [tx, ty],
                expected_value: eq.expected_value + 0.10,
                spacing_value: 0.0,
                coach_alignment: 0.08,
                risk_cost: 0.04,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        } else if !guarding_active_screener
            && ctx.shell.role == ShellRole::LowMan
            && ctx.any_roller_visible
        {
            for o_pos in 0..5 {
                let o_slot = ctx.off_idx * 5 + o_pos;
                if o_slot == ctx.my_off_slot
                    || !belief.actors[o_slot].active
                    || belief.actors[o_slot].signal_cue != PublicCue::SlipOrRoll as u8
                {
                    continue;
                }
                let rxy = belief.actors[o_slot].pos_xy;
                let my_snap = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
                let my_v = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                    &self.tunables,
                    my_snap,
                );
                let off_r = self.state.team_states[ctx.off_idx].active_lineup_slots[o_pos];
                let (r_v, r_hw) = if off_r != ROSTER_IDX_NONE {
                    let rs = &self.teams[ctx.off_idx].players[usize::from(off_r) % 15];
                    (
                        crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                            &self.tunables,
                            rs,
                        ),
                        rs.physical.shoulder_half_width_m(),
                    )
                } else {
                    (6.0, 0.30)
                };
                let tag_offset = super::super::chain_physics::roller_seal_offset_m(
                    my_snap.physical.shoulder_half_width_m(),
                    r_hw,
                );
                if super::super::chain_physics::roller_threatens_rim(
                    rxy,
                    r_v,
                    ctx.rim_xy,
                    ctx.my_xy,
                    my_v,
                    tag_offset,
                ) {
                    let r_to_rim_x = ctx.rim_xy.0 - rxy[0];
                    let r_to_rim_y = ctx.rim_xy.1 - rxy[1];
                    let r_len = libm::hypot(r_to_rim_x, r_to_rim_y).max(0.25);
                    let (tag_x, tag_y) = ctx.nav_bounds.clamp(
                        rxy[0] + (r_to_rim_x / r_len) * tag_offset,
                        rxy[1] + (r_to_rim_y / r_len) * tag_offset,
                    );
                    out.push(Affordance {
                        kind: IntentKind::HelpRim,
                        target_slot: o_slot as u8,
                        target_xy: [tag_x, tag_y],
                        expected_value: BASE_POSS_EPV * 0.90,
                        spacing_value: 0.0,
                        coach_alignment: 0.06,
                        risk_cost: ctx.shooter_gravity * ctx.shooter_gravity * 0.14,
                        commit_ticks: 6,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                    break;
                }
            }
        }

        // 公开 CallScreen 预备态：持球人已发出掩护信号但掩护人尚在移动途中，掩护人防守提前准备沉退/延误
        if !guarding_active_screener && guarding_called_screener {
            let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
            let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
            let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.25);
            let h_ux = h_to_rim_x / h_to_rim_len;
            let h_uy = h_to_rim_y / h_to_rim_len;
            let (drop_x, drop_y) = ctx.nav_bounds.clamp(
                ctx.my_off_xy[0] + h_ux * 2.10,
                ctx.my_off_xy[1] + h_uy * 2.10,
            );
            out.push(Affordance {
                kind: IntentKind::HelpRim,
                target_slot: ctx.my_off_slot as u8,
                target_xy: [drop_x, drop_y],
                expected_value: eq.expected_value + 0.04,
                spacing_value: 0.0,
                coach_alignment: 0.10,
                risk_cost: 0.06,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
            let (hedge_x, hedge_y) = ctx.nav_bounds.clamp(
                ctx.my_off_xy[0] + h_ux * 0.90,
                ctx.my_off_xy[1] + h_uy * 0.90,
            );
            out.push(Affordance {
                kind: IntentKind::StuntRecover,
                target_slot: ctx.handler_slot as u8,
                target_xy: [hedge_x, hedge_y],
                expected_value: eq.expected_value + 0.02,
                spacing_value: 0.0,
                coach_alignment: 0.08,
                risk_cost: 0.08,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        }
    }

    /// 连续无球防守失分最小化求解器（0-alloc、180°主客对称、纯 WorldBelief）：
    /// 最小化 `L_def(x) = P_rim * RimRisk(x) + P_pass * ManShotEV(x) + Paint3SecBarrier(x) + TimeCost(dt)`。
    fn solve_off_ball_defense_equilibrium(
        &self,
        ctx: &DefenseCtx,
        off_lead_xy: [f64; 2],
        own_paint_ds: u16,
    ) -> OffBallDefEquilibrium {
        let belief = &self.player_harnesses[ctx.slot].belief;
        let coach = &self.coach_intents[ctx.def_idx];
        let snap = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
        let my_vel = belief.actors[ctx.slot].vel_xy;
        let my_max_spd = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            snap,
        )
        .max(4.5);
        let my_max_acc = crate::world_physics::ground_decel_mps2(
            snap.attributes[AttrIdx::Acceleration],
            snap.physical.weight_kg,
        );

        // 1. 突破/篮下威胁强度 P_rim（完全连续，零硬阈值阶跃）
        let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
        let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
        let h_dist_rim = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
        let h_vel = if ctx.has_handler && ctx.handler_slot < 10 {
            belief.actors[ctx.handler_slot].vel_xy
        } else {
            [0.0, 0.0]
        };
        let h_vel_toward_rim =
            ((h_vel[0] * h_to_rim_x + h_vel[1] * h_to_rim_y) / h_dist_rim).max(0.0);
        // 持球主防人是否已失位落后
        let handler_pos = ctx.handler_slot % 5;
        let onball_def_slot = (0..5)
            .find(|&dp| usize::from(ctx.eff_matchups[dp]).min(4) == handler_pos)
            .map(|dp| ctx.def_idx * 5 + dp);
        let primary_beaten = onball_def_slot.is_some_and(|ds| {
            belief.actors[ds].active && {
                let dxy = belief.actors[ds].pos_xy;
                let d_rim = libm::hypot(ctx.rim_xy.0 - dxy[0], ctx.rim_xy.1 - dxy[1]);
                d_rim > h_dist_rim - 0.15
            }
        });
        let drive_depth_p = ((7.8 - h_dist_rim) / 4.8).clamp(0.0, 1.0);
        let drive_speed_p = (h_vel_toward_rim / 5.5).clamp(0.0, 1.0);
        let drive_boost = if ctx.handler_is_driving { 0.32 } else { 0.0 }
            + if primary_beaten { 0.25 } else { 0.0 }
            + if ctx.any_roller_visible || ctx.my_off_slip_or_roll {
                0.22
            } else {
                0.0
            };
        let rim_threat_p = if ctx.has_handler && h_dist_rim < 11.5 {
            (drive_depth_p * (0.45 + 0.55 * drive_speed_p) + drive_boost * drive_depth_p)
                .clamp(0.0, 1.0)
        } else if !ctx.has_handler
            && belief.ball.in_flight
            && !belief.ball.is_shot
            && h_dist_rim < 11.5
        {
            // 传球飞行中保持连续护筐风险（避免每次 0.4s 传球导致护筐场瞬间跌零引起往返折返）
            (drive_depth_p * 0.50).clamp(0.08, 0.55)
        } else if ctx.has_handler {
            // 转换期持球人尚在远端，仍有基础护筐底噪
            0.18
        } else {
            0.05
        };

        // 2. 去中心化护筐覆盖检测（仅基于 WorldBelief，排除主防人）
        let my_dist_rim = libm::hypot(ctx.rim_xy.0 - ctx.my_xy[0], ctx.rim_xy.1 - ctx.my_xy[1]);
        let mut closer_rim_helpers = 0u8;
        for d_pos in 0..5 {
            let ds = ctx.def_idx * 5 + d_pos;
            if ds == ctx.slot || Some(ds) == onball_def_slot || !belief.actors[ds].active {
                continue;
            }
            let dxy = belief.actors[ds].pos_xy;
            let dr = libm::hypot(ctx.rim_xy.0 - dxy[0], ctx.rim_xy.1 - dxy[1]);
            if dr < 3.4 && dr + 0.35 < my_dist_rim {
                closer_rim_helpers = closer_rim_helpers.saturating_add(1);
            }
        }
        let help_dup_pen = match closer_rim_helpers {
            0 => 0.0_f32,
            1 => 0.65_f32,
            _ => 0.95_f32,
        };

        // 3. 篮下护筐锚点（沿持球人→篮筐连线距篮筐约 1.55m）
        let help_depth = 1.55;
        let (hx_int, hy_int) = ctx.nav_bounds.clamp(
            ctx.rim_xy.0 - (h_to_rim_x / h_dist_rim) * help_depth,
            ctx.rim_xy.1 - (h_to_rim_y / h_dist_rim) * help_depth,
        );
        let help_anchor_xy = [hx_int, hy_int];

        // 4. 对位人接球投射威胁（在后场或远离三分线时自然衰减）
        let off_dist_rim =
            libm::hypot(ctx.rim_xy.0 - off_lead_xy[0], ctx.rim_xy.1 - off_lead_xy[1]);
        let dist_off_to_ball = libm::hypot(
            off_lead_xy[0] - ctx.handler_xy[0],
            off_lead_xy[1] - ctx.handler_xy[1],
        );
        let pass_flight_t = (dist_off_to_ball / 15.5).clamp(0.15, 0.72);
        let range_factor = ((11.2 - off_dist_rim) / 3.5).clamp(0.05, 1.0);
        let man_shot_epv = ((f64::from(ctx.my_off_shot_epv)
            .max(f64::from(ctx.shooter_gravity) * 1.15))
            * range_factor)
            .clamp(0.08, 1.50);
        let offball_screen_weight = match self.active_offball_screen_coverage(ctx.def_idx) {
            Some(crate::config_ir::OffBallScreenCoverage::GoUnder) => 0.78,
            Some(crate::config_ir::OffBallScreenCoverage::ChaseOver) => 1.10,
            Some(crate::config_ir::OffBallScreenCoverage::TopLock) => 1.24,
            Some(crate::config_ir::OffBallScreenCoverage::Switch) => 1.04,
            None => 1.0,
        };

        // 5. 防守三秒连续势垒参数
        let def3s_active = self.ruleset.clocks.defensive_3sec_enabled && own_paint_ds >= 10;
        let def3s_urgency = if def3s_active {
            ((f64::from(own_paint_ds) - 10.0) / 10.0).clamp(0.0, 2.5)
        } else {
            0.0
        };
        let off_to_rim_x = ctx.rim_xy.0 - off_lead_xy[0];
        let off_to_rim_y = ctx.rim_xy.1 - off_lead_xy[1];
        let off_to_rim_len = libm::hypot(off_to_rim_x, off_to_rim_y).max(0.2);
        let or_ux = off_to_rim_x / off_to_rim_len;
        let or_uy = off_to_rim_y / off_to_rim_len;

        // 锚点 12：持球人篮筐侧 1.05m（用于前瞻主防人收敛以及评估是否确实需要单人补扑/夹击）
        let ball_anchor_xy = {
            let (bx, by) = ctx.nav_bounds.clamp(
                ctx.handler_xy[0] + (h_to_rim_x / h_dist_rim) * 1.05,
                ctx.handler_xy[1] + (h_to_rim_y / h_dist_rim) * 1.05,
            );
            [bx, by]
        };

        // 5v5 统一零和状态视图（0-alloc、纯 WorldBelief、Stackelberg 队友运动学前瞻）：
        // 打破“把队友钉死在静止位置导致 3 人同时扑防一个空位接球”的 Cournot 同步扎堆：
        // - 已知有效主防人（onball_def_pos）在 MPC 时域 DEF_MPC_TAU_S 内必然向持球人收敛；
        // - 若主防人被彻底甩开（ETA > 0.55s）且存在更快的唯一无球协防扑防者，其余队友前瞻该唯一协防者收敛向球，
        //   从而让非主扑防者评估 ball_anchor_xy 时的边际降分收益自然跌近 0，自觉留守各自对位或执行二线轮转。
        const DEF_MPC_TAU_S: f64 = 0.45;
        let off_lineup = &self.state.team_states[ctx.off_idx].active_lineup_slots;
        let def_lineup = &self.state.team_states[ctx.def_idx].active_lineup_slots;
        let off_players = &self.teams[ctx.off_idx].players;
        let def_players = &self.teams[ctx.def_idx].players;
        let base_state = build_tactical_state_view(
            belief,
            ctx.off_idx,
            ctx.def_idx,
            ctx.has_handler,
            ctx.handler_slot % 5,
            ctx.rim_xy,
            ctx.attack_dir,
            self.state.shot_clock_ds.unwrap_or(self.state.game_clock_ds),
        );
        let mut pred_state = base_state;
        if ctx.has_handler {
            let onball_def_pos_opt = (0..5)
                .find(|&dp| usize::from(ctx.eff_matchups[dp]).min(4) == handler_pos);
            let mut def_ball_eta = [f64::INFINITY; 5];
            for dp in 0..5 {
                let ds_slot = ctx.def_idx * 5 + dp;
                if !belief.actors[ds_slot].active {
                    continue;
                }
                let dr = def_lineup[dp];
                let (d_spd, d_acc) = if dr != ROSTER_IDX_NONE {
                    let dsnap = &def_players[usize::from(dr) % 15];
                    (
                        crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                            &self.tunables,
                            dsnap,
                        )
                        .max(4.5),
                        crate::world_physics::ground_decel_mps2(
                            dsnap.attributes[AttrIdx::Acceleration],
                            dsnap.physical.weight_kg,
                        ),
                    )
                } else {
                    (6.4, 7.5)
                };
                def_ball_eta[dp] = kinematic_arrival_time_s(
                    belief.actors[ds_slot].pos_xy,
                    belief.actors[ds_slot].vel_xy,
                    ball_anchor_xy,
                    d_spd,
                    d_acc,
                );
            }
            let advance_toward_ball = |pos: [f64; 2], eta: f64, tau: f64| -> [f64; 2] {
                if !eta.is_finite() || eta <= 1.0e-6 {
                    return ball_anchor_xy;
                }
                // 使用含初速与制动转向物理的运动学 ETA 比例推进，避免忽略惯性瞬移
                let frac = (tau / eta).clamp(0.0, 1.0);
                let (nx, ny) = ctx.nav_bounds.clamp(
                    pos[0] + (ball_anchor_xy[0] - pos[0]) * frac,
                    pos[1] + (ball_anchor_xy[1] - pos[1]) * frac,
                );
                [nx, ny]
            };
            // 1) 前瞻名义/有效主防人向持球人收敛（0-alloc、180° 对称）
            let mut onball_eta = f64::INFINITY;
            if let Some(ob_pos) = onball_def_pos_opt {
                if ob_pos != ctx.pos_idx && pred_state.def_active[ob_pos] {
                    onball_eta = def_ball_eta[ob_pos];
                    pred_state.def_xy[ob_pos] = advance_toward_ball(
                        pred_state.def_xy[ob_pos],
                        onball_eta,
                        DEF_MPC_TAU_S,
                    );
                }
            }
            // 2) 若主防人被明显甩开（onball_eta > 0.55s），找出唯一最快无球协防扑防者；
            //    其余队友前瞻该唯一协防者向球收敛，避免 2–3 名无球防守人同时扑向同一个空位持球人
            let mut fastest_helper_pos: Option<usize> = None;
            let mut fastest_helper_eta = f64::INFINITY;
            for dp in 0..5 {
                if Some(dp) == onball_def_pos_opt || !pred_state.def_active[dp] {
                    continue;
                }
                if def_ball_eta[dp] + 1.0e-9 < fastest_helper_eta {
                    fastest_helper_eta = def_ball_eta[dp];
                    fastest_helper_pos = Some(dp);
                }
            }
            if onball_eta > 0.55 {
                if let Some(fh_pos) = fastest_helper_pos
                    .filter(|&fp| fp != ctx.pos_idx && fastest_helper_eta + 0.15 < onball_eta)
                {
                    pred_state.def_xy[fh_pos] = advance_toward_ball(
                        pred_state.def_xy[fh_pos],
                        fastest_helper_eta,
                        DEF_MPC_TAU_S,
                    );
                }
            }
            // 3) 任何其他已在近区明显高速冲向球的队友，沿其公开观测速度前瞻 0.35s
            for dp in 0..5 {
                if dp == ctx.pos_idx
                    || Some(dp) == onball_def_pos_opt
                    || !pred_state.def_active[dp]
                {
                    continue;
                }
                let pxy = base_state.def_xy[dp];
                let pvel = base_state.def_vel[dp];
                let dx = ball_anchor_xy[0] - pxy[0];
                let dy = ball_anchor_xy[1] - pxy[1];
                let dist = libm::hypot(dx, dy);
                if dist > 0.3 && dist < 3.5 {
                    let closing_v = (pvel[0] * dx + pvel[1] * dy) / dist;
                    if closing_v > 1.5 {
                        let (nx, ny) = ctx
                            .nav_bounds
                            .clamp(pxy[0] + pvel[0] * 0.35, pxy[1] + pvel[1] * 0.35);
                        pred_state.def_xy[dp] = [nx, ny];
                    }
                }
            }
        }

        // 若主防人不在近身或处于弱侧，无此防守人时的基准进攻 EPV（基于同一前瞻状态，保证边际效用一致）
        let v_absent = {
            let mut s_abs = pred_state;
            s_abs.def_active[ctx.pos_idx] = false;
            eval_offensive_state_epv(
                &self.geom,
                &s_abs,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total
        };

        // 连续失分场 L_static(p) = V_off(pred(p)) + RoleDiscipline(p) + CoachRiskPrior(p) + Geometry/RuleConstraints(p)
        // 真正把已算出的 1v1 对位、动态壳层角色（ShellRole）与教练防守角色（DefensiveRole）接入连续均衡求解器
        let help_agg_delta = f64::from(coach.help_aggressiveness) - 0.5;
        let perim_press_delta = f64::from(coach.perimeter_pressure) - 0.5;
        let screen_cov_delta = offball_screen_weight - 1.0;
        let my_def_role = coach.def_roles[ctx.pos_idx];
        let (role_man_bias, role_help_bias, role_nail_bias) = match ctx.shell.role {
            ShellRole::StrongSideDeny => (0.16_f64, -0.06_f64, 0.0_f64),
            ShellRole::LowMan => {
                let man_b = if rim_threat_p > 0.35 { -0.04 } else { 0.06 };
                (man_b, 0.14, 0.0)
            }
            ShellRole::NailHelper => (
                0.08,
                0.02,
                if ctx.shell.handler_penetrating_perimeter {
                    0.12
                } else {
                    0.0
                },
            ),
            ShellRole::WeakSidePerimeter => (0.10, -0.02, 0.0),
            ShellRole::OnBall => (0.12, 0.0, 0.0),
        };
        let (archetype_man_bias, archetype_help_bias) = match my_def_role {
            crate::DefensiveRole::OffBallChaser => (0.10_f64, -0.06_f64),
            crate::DefensiveRole::RimAnchor => (-0.04, 0.10),
            crate::DefensiveRole::Roamer => (-0.02, 0.06),
            crate::DefensiveRole::PoaStopper => (0.06, -0.02),
            crate::DefensiveRole::SwitchWing => (0.04, 0.0),
        };
        let total_man_discipline =
            (0.14 + role_man_bias + archetype_man_bias + perim_press_delta * 0.14 + screen_cov_delta * 0.22)
                .clamp(0.02, 0.48);
        let total_help_discipline = (help_agg_delta * 0.14 + role_help_bias + archetype_help_bias)
            .clamp(-0.18, 0.28);

        let eval_static_loss = |pt: [f64; 2]| -> f64 {
            let mut s = pred_state;
            s.def_xy[ctx.pos_idx] = pt;
            let ev = eval_offensive_state_epv(
                &self.geom,
                &s,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            );
            let mut loss = ev.v_total;

            // (a) 对位人职责 + 壳层角色/防守职能 + 教练连续风险偏好（纯连续平滑项，无硬截断）
            let d_help = libm::hypot(pt[0] - help_anchor_xy[0], pt[1] - help_anchor_xy[1]);
            let t_help = d_help / my_max_spd;
            let d_man = libm::hypot(pt[0] - off_lead_xy[0], pt[1] - off_lead_xy[1]);
            let t_close = d_man / my_max_spd;
            let close_deficit = (t_close - pass_flight_t * 0.62).max(0.0);
            let open_frac = close_deficit / (close_deficit + 0.30);

            loss += total_help_discipline * rim_threat_p * (t_help / (t_help + 0.52));
            loss += total_man_discipline * man_shot_epv.min(1.25) * open_frac;
            if role_nail_bias > 0.0 {
                let d_nail = libm::hypot(pt[0] - ctx.shell.nail_xy[0], pt[1] - ctx.shell.nail_xy[1]);
                let t_nail = d_nail / my_max_spd;
                loss += role_nail_bias * (t_nail / (t_nail + 0.55));
            }
            // (b) 贴防内侧几何约束（平滑衰减，零 3.2m 阶跃悬崖）与球-你-人视野微偏
            let rel_x = pt[0] - off_lead_xy[0];
            let rel_y = pt[1] - off_lead_xy[1];
            let along_rim = rel_x * or_ux + rel_y * or_uy;
            let near_man_w = ((3.4 - d_man) / 1.2).clamp(0.0, 1.0);
            if along_rim < 0.55 && near_man_w > 0.0 {
                loss += (0.55 - along_rim) * 0.22 * near_man_w;
            }
            let d_ball_pt = libm::hypot(pt[0] - ctx.handler_xy[0], pt[1] - ctx.handler_xy[1]);
            loss += (d_ball_pt / 24.0) * 0.03;

            // (c) 防守三秒连续势垒（NBA 规则约束）
            if def3s_urgency > 0.0
                && self.geom.is_in_paint(pt[0], pt[1], ctx.attack_dir, 0.20)
                && d_man > 1.25
            {
                loss += 0.55 * def3s_urgency * def3s_urgency;
            }

            loss
        };

        // 6. 统一滚动时域可达集控制（Receding-Horizon Bellman MPC，0-alloc、严格 180° 主客对称）：
        // 预评估 15 个终端防守均衡锚点（含护筐/跟人/三角/三秒踏出 + 扑防夹击持球人 + 劈分传球路线 + 弱侧 X-Out）
        let lerp_clamp = |a: [f64; 2], b: [f64; 2], t: f64| -> [f64; 2] {
            let (x, y) = ctx
                .nav_bounds
                .clamp(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
            [x, y]
        };
        let tri_clamp = |w_off: f64, w_help: f64, w_ball: f64| -> [f64; 2] {
            let (x, y) = ctx.nav_bounds.clamp(
                off_lead_xy[0] * w_off + help_anchor_xy[0] * w_help + ctx.handler_xy[0] * w_ball,
                off_lead_xy[1] * w_off + help_anchor_xy[1] * w_help + ctx.handler_xy[1] * w_ball,
            );
            [x, y]
        };
        let ad = ctx.attack_dir;
        let paint_edge_y = (self.geom.paint_width_m * 0.5 + 0.45).min(ctx.nav_bounds.max_y);
        let tap_out_pos = {
            let (x, y) = ctx.nav_bounds.clamp(ctx.my_xy[0], ad * paint_edge_y);
            [x, y]
        };
        let tap_out_neg = {
            let (x, y) = ctx.nav_bounds.clamp(ctx.my_xy[0], -ad * paint_edge_y);
            [x, y]
        };
        // 锚点 13：劈分持球人与对位人（虚晃协防 / 干扰出球路线）
        let stunt_split_xy = lerp_clamp(off_lead_xy, ctx.handler_xy, 0.50);
        // 锚点 14：弱侧 X-Out 一防二劈分（若低位协防已内收，同时兼顾对位人与放空底角）
        let xout_split_xy = if let Some(vac_xy) = ctx.shell.vacated_low_man_off_xy {
            lerp_clamp(off_lead_xy, vac_xy, 0.55)
        } else {
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.50)
        };
        let terminal_anchors: [[f64; 2]; 15] = [
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.08),
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.22),
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.38),
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.55),
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.75),
            lerp_clamp(off_lead_xy, help_anchor_xy, 0.95),
            tri_clamp(0.65, 0.20, 0.15),
            tri_clamp(0.45, 0.35, 0.20),
            tri_clamp(0.30, 0.50, 0.20),
            tri_clamp(0.20, 0.65, 0.15),
            tap_out_pos,
            tap_out_neg,
            ball_anchor_xy,
            stunt_split_xy,
            xout_split_xy,
        ];
        // 防守三秒踏出锚点仅在己方正处于防守三秒区且存在三秒违例紧迫度时才物理有效；
        // 否则在后场/中场会变成零路程局部陷阱（dt_go ≈ 0），诱发退防球员滞留后场不动。
        let allow_tap_out = def3s_urgency > 0.0
            && self
                .geom
                .is_in_paint(ctx.my_xy[0], ctx.my_xy[1], ctx.attack_dir, 0.20);
        let mut terminal_loss = [f64::INFINITY; 15];
        for g in 0..15 {
            if !allow_tap_out && (g == 10 || g == 11) {
                continue;
            }
            terminal_loss[g] = eval_static_loss(terminal_anchors[g]);
        }

        // 在身体坐标系 0.45s 物理可达速度盘 R(x, v, tau) 上求解 Bellman 一步失分最小化
        let reachable = sample_reachable_velocity_disk(
            ctx.my_xy,
            my_vel,
            my_max_spd,
            my_max_acc,
            DEF_MPC_TAU_S,
            ctx.nav_bounds,
            ctx.attack_dir,
        );
        let dv_scale = (my_max_acc * DEF_MPC_TAU_S).max(1.0);
        let mut best_idx = 0usize;
        let mut best_goal_idx = 0usize;
        let mut best_loss = f64::INFINITY;
        let ob_player = &self.state.players[usize::from(ctx.roster)];
        let ob_fatigue = player_fatigue(ob_player, &self.tunables);
        let ob_burst = ob_player.burst_energy;

        for (idx, &(x_next, v_next)) in reachable.iter().enumerate() {
            let l_now = eval_static_loss(x_next);
            let mut l_go = f64::INFINITY;
            let mut g_best = 0usize;
            for g in 0..15 {
                if !allow_tap_out && (g == 10 || g == 11) {
                    continue;
                }
                let dt_go = kinematic_arrival_time_s(
                    x_next,
                    v_next,
                    terminal_anchors[g],
                    my_max_spd,
                    my_max_acc,
                );
                let u_go = terminal_loss[g] + 0.30 * dt_go;
                if u_go + 1.0e-9 < l_go {
                    l_go = u_go;
                    g_best = g;
                }
            }
            let dv = libm::hypot(v_next[0] - my_vel[0], v_next[1] - my_vel[1]);
            let dv_norm = dv / dv_scale;
            let step_dist = libm::hypot(x_next[0] - ctx.my_xy[0], x_next[1] - ctx.my_xy[1]);
            let effort_pen = f64::from(eval_action_energy_cost_pts(
                ob_fatigue,
                ob_burst,
                step_dist,
                (dv_norm * dv_norm).clamp(0.0, 1.0),
                ctx.adv.clock_urgency,
            ));
            let j_loss = 0.35 * l_now + 0.65 * l_go + effort_pen;
            if j_loss + 1.0e-9 < best_loss {
                best_loss = j_loss;
                best_idx = idx;
                best_goal_idx = g_best;
            }
        }

        let (best_next, best_vel) = reachable[best_idx];
        let best_spd = libm::hypot(best_vel[0], best_vel[1]);
        // 牛顿制动距离前馈（L1 停车控制器的精确逆映射）：x_cmd = x_next + (|v*| / (2 * a_max)) * v*
        let brake_lead_s = best_spd / (2.0 * my_max_acc);
        let (cmd_x, cmd_y) = ctx.nav_bounds.clamp(
            best_next[0] + best_vel[0] * brake_lead_s,
            best_next[1] + best_vel[1] * brake_lead_s,
        );
        let best_xy = [cmd_x, cmd_y];
        let best_goal_xy = terminal_anchors[best_goal_idx];

        // 7. 语义标签映射（基于 Bellman 终端最优锚点自然区分 GuardBall / HelpRim / DenyPass，底层坐标完全连续）
        let d_best_help = libm::hypot(
            best_goal_xy[0] - help_anchor_xy[0],
            best_goal_xy[1] - help_anchor_xy[1],
        );
        let d_best_man = libm::hypot(
            best_goal_xy[0] - off_lead_xy[0],
            best_goal_xy[1] - off_lead_xy[1],
        );
        let d_best_rim = libm::hypot(
            best_goal_xy[0] - ctx.rim_xy.0,
            best_goal_xy[1] - ctx.rim_xy.1,
        );
        let d_best_ball = libm::hypot(
            best_goal_xy[0] - ctx.handler_xy[0],
            best_goal_xy[1] - ctx.handler_xy[1],
        );
        let is_ball_pressure = best_goal_idx == 12 && ctx.has_handler && d_best_ball < 2.2;
        let prev_was_help = self.player_harnesses[ctx.slot].intent.kind == IntentKind::HelpRim;
        let is_rim_help = if is_ball_pressure {
            false
        } else if prev_was_help {
            rim_threat_p > 0.22
                && help_dup_pen == 0.0
                && d_best_help < d_best_man + 0.55
                && d_best_rim < 4.6
        } else {
            rim_threat_p > 0.34
                && help_dup_pen == 0.0
                && d_best_help + 0.35 < d_best_man
                && d_best_rim < 4.2
        };
        let kind = if is_ball_pressure {
            IntentKind::GuardBall
        } else if is_rim_help {
            IntentKind::HelpRim
        } else {
            IntentKind::DenyPass
        };
        let late_stay_bonus = if ctx.adv.situation == CourtSituation::LateClock {
            0.08_f32
        } else {
            0.0_f32
        };
        // 将最小失分映射为同货币防守效用（移除本防守人时的进攻 EPV 减去最优站位残余 V_off = 实际挽回的 EPV）
        let best_v_off = {
            let mut s_opt = pred_state;
            s_opt.def_xy[ctx.pos_idx] = best_goal_xy;
            eval_offensive_state_epv(
                &self.geom,
                &s_opt,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total
        };
        let help_v_off = {
            let mut s_help = pred_state;
            s_help.def_xy[ctx.pos_idx] = help_anchor_xy;
            eval_offensive_state_epv(
                &self.geom,
                &s_help,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total
        };
        let saved_epv = (v_absent - best_v_off).max(0.0) as f32;
        let help_saved_epv = (v_absent - help_v_off).max(0.0) as f32;
        let expected_value =
            (HALFCOURT_BASE_EPV * 0.42 + saved_epv * 0.95 + late_stay_bonus).max(0.28);
        let risk_cost = 0.04_f32;

        OffBallDefEquilibrium {
            kind,
            target_xy: best_xy,
            expected_value,
            risk_cost,
            rim_threat_p,
            help_dup_pen,
            help_anchor_xy,
            help_saved_epv,
        }
    }

    fn push_defense_zone(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;

        let belief = &self.player_harnesses[ctx.slot].belief;
        let coach = &self.coach_intents[ctx.def_idx];
        let shrink = f64::from(coach.help_aggressiveness).clamp(0.0, 1.0);
        let ball_depth = ((ctx.rim_xy.0 - ctx.handler_xy[0]) * ctx.attack_dir).clamp(0.5, 11.5);
        let ball_y = ctx.handler_xy[1];
        let half_w = self.geom.half_width_m;
        let sym_sign = ctx.attack_dir;
        let own_paint_ds = self.state.players[usize::from(ctx.roster)].paint_timer_ds;
        let z_role = usize::from(coach.zone_roles[ctx.pos_idx]).min(4);

        // 1. 按联防结构与动态 roster 联防职责 `z_role` 计算 5 名防守人的动态防区锚点与持球接管判定（180° 对称）
        let (anchor_depth, mut anchor_y, is_ball_in_my_zone) = match coach.shell_structure {
            DefensiveShellStructure::Zone32 => match z_role {
                0 => {
                    // 弧顶中卫（Point）
                    let depth = (6.65 - shrink * 0.30 + (ball_depth - 6.8).clamp(-1.0, 1.0) * 0.25)
                        .clamp(5.2, 7.6);
                    let y = (ball_y * 0.35).clamp(-2.2, 2.2);
                    let in_zone = (4.5..=10.2).contains(&ball_depth) && libm::fabs(ball_y) <= 2.4;
                    (depth, y, in_zone)
                }
                1 | 2 => {
                    // 上线左右两翼
                    let side = if z_role == 1 { sym_sign } else { -sym_sign };
                    let depth = (5.45 - shrink * 0.30).clamp(4.2, 6.6);
                    let y = (side * 3.85 + ball_y * 0.30).clamp(-(half_w - 0.9), half_w - 0.9);
                    let in_zone = (3.0..=9.5).contains(&ball_depth) && ball_y * side > 1.8;
                    (depth, y, in_zone)
                }
                _ => {
                    // 底线双大个（pos 3 = +sym_sign, pos 4 = -sym_sign）
                    let side = if z_role == 3 { sym_sign } else { -sym_sign };
                    let depth = if ball_depth < 4.0 && ball_y * side > 1.5 {
                        (ball_depth - 0.3).clamp(1.3, 3.2)
                    } else {
                        (2.15 - shrink * 0.20).clamp(1.5, 2.8)
                    };
                    let y = (side * 2.25 + ball_y * 0.32).clamp(-(half_w - 0.9), half_w - 0.9);
                    let in_zone = ball_depth < 4.5
                        && (ball_y * side > 0.2 || (libm::fabs(ball_y) <= 0.2 && z_role == 3));
                    (depth, y, in_zone)
                }
            },
            DefensiveShellStructure::Zone131 => match z_role {
                0 => {
                    // 1-3-1 顶部尖兵
                    let depth = (6.85 - shrink * 0.25).clamp(5.6, 7.8);
                    let y = (ball_y * 0.40).clamp(-2.6, 2.6);
                    let in_zone = (5.0..=10.5).contains(&ball_depth) && libm::fabs(ball_y) <= 2.8;
                    (depth, y, in_zone)
                }
                1 | 2 => {
                    // 1-3-1 中层两翼
                    let side = if z_role == 1 { sym_sign } else { -sym_sign };
                    let depth = (4.35 - shrink * 0.25).clamp(3.2, 5.4);
                    let y = (side * 3.95 + ball_y * 0.28).clamp(-(half_w - 0.9), half_w - 0.9);
                    let in_zone = (2.6..=8.5).contains(&ball_depth) && ball_y * side > 2.0;
                    (depth, y, in_zone)
                }
                3 => {
                    // 1-3-1 底线游走人（跑双底角）
                    let depth = 1.65;
                    let y = (ball_y * 0.72).clamp(-(half_w - 0.9), half_w - 0.9);
                    let in_zone = ball_depth < 3.6 && libm::fabs(ball_y) > 2.2;
                    (depth, y, in_zone)
                }
                _ => {
                    // 1-3-1 罚球线/油漆区中轴（pos 4）
                    let depth = (3.40 - shrink * 0.25).clamp(2.2, 4.2);
                    let y = (ball_y * 0.28).clamp(-1.4, 1.4);
                    let in_zone = ball_depth < 4.8 && libm::fabs(ball_y) <= 2.2;
                    (depth, y, in_zone)
                }
            },
            _ => match z_role {
                // Zone23（默认经典 2-3 联防）
                0 | 1 => {
                    let side = if z_role == 0 { sym_sign } else { -sym_sign };
                    let depth_base = 6.35 - shrink * 0.35;
                    let depth_shift = if ball_depth > 7.5 {
                        0.75
                    } else if ball_depth < 3.5 {
                        -0.65
                    } else {
                        (ball_depth - 5.8) * 0.28
                    };
                    let depth = (depth_base + depth_shift).clamp(4.4, 7.6);
                    let y_raw = side * (2.30 - shrink * 0.25) + ball_y * 0.40;
                    let y = if ball_y * side < -1.0 {
                        y_raw.clamp(-1.9, 1.9)
                    } else {
                        y_raw.clamp(-(half_w - 1.2), half_w - 1.2)
                    };
                    let on_my_side =
                        ball_y * side > 0.35 || (libm::fabs(ball_y) <= 0.35 && z_role == 0);
                    let in_zone = (3.5..=10.4).contains(&ball_depth) && on_my_side;
                    (depth, y, in_zone)
                }
                2 | 3 => {
                    let side = if z_role == 2 { sym_sign } else { -sym_sign };
                    let on_ball_corner = ball_depth < 5.2 && ball_y * side > 1.2;
                    let weak_side_pinch = ball_y * side < -1.0;
                    let depth = if on_ball_corner {
                        (ball_depth - 0.35).clamp(1.2, 4.4)
                    } else if weak_side_pinch {
                        (2.20 - shrink * 0.20).clamp(1.5, 2.7)
                    } else {
                        (2.85 - shrink * 0.25).clamp(2.0, 3.6)
                    };
                    let y_base = if on_ball_corner {
                        side * (half_w - 1.55)
                    } else if weak_side_pinch {
                        side * (1.85 - shrink * 0.20)
                    } else {
                        side * (3.65 - shrink * 0.30)
                    };
                    let y = if on_ball_corner {
                        (y_base * 0.55 + ball_y * 0.45).clamp(-(half_w - 0.85), half_w - 0.85)
                    } else {
                        (y_base + ball_y * 0.36).clamp(-(half_w - 0.85), half_w - 0.85)
                    };
                    let in_zone = ball_depth < 5.2 && ball_y * side > 1.2;
                    (depth, y, in_zone)
                }
                _ => {
                    let ball_at_nail =
                        (3.8..=6.6).contains(&ball_depth) && libm::fabs(ball_y) < 2.2;
                    let depth = if ball_at_nail {
                        2.85
                    } else if ball_depth < 3.4 {
                        1.55
                    } else {
                        (2.00 - shrink * 0.20).clamp(1.45, 2.45)
                    };
                    let y = (ball_y * 0.36).clamp(-1.55, 1.55);
                    let in_zone = ball_depth < 3.6 && libm::fabs(ball_y) < 2.4;
                    (depth, y, in_zone)
                }
            },
        };

        // NBA 防守三秒“一脚在内一脚在外”节奏：中路轴心在三秒计时 >= 9ds 且无贴身进攻人时，
        // 主动向球侧油漆区边缘微移重置计时，避免卡死到 14ds 紧急抽离产生来回折返。
        if self.ruleset.clocks.defensive_3sec_enabled && z_role == 4 && own_paint_ds >= 9 {
            let paint_edge_y = self.geom.paint_width_m * 0.5 + 0.30;
            let edge_sign = if ball_y > 1.0e-6 {
                1.0
            } else if ball_y < -1.0e-6 {
                -1.0
            } else {
                sym_sign
            };
            anchor_y = edge_sign * paint_edge_y;
        }

        let (base_ax, base_ay) = ctx
            .nav_bounds
            .clamp(ctx.rim_xy.0 - ctx.attack_dir * anchor_depth, anchor_y);

        // 2. 防区内无球射手威胁感知：若己方防区附近 (< 4.2m) 存在进攻球员，向其篮筐侧贴近 55% 避免大空位三分
        let mut zone_xy = [base_ax, base_ay];
        let mut nearest_zone_off: Option<(usize, [f64; 2], f64)> = None;
        for o_pos in 0..5 {
            let o_slot = ctx.off_idx * 5 + o_pos;
            if !belief.actors[o_slot].active || o_slot == ctx.handler_slot {
                continue;
            }
            let oxy = belief.actors[o_slot].pos_xy;
            let d_anchor = libm::hypot(oxy[0] - base_ax, oxy[1] - base_ay);
            if d_anchor < 4.2 && nearest_zone_off.is_none_or(|(_, _, bd)| d_anchor + 1.0e-6 < bd) {
                nearest_zone_off = Some((o_slot, oxy, d_anchor));
            }
        }
        if let Some((_, oxy, _)) = nearest_zone_off {
            let rx = ctx.rim_xy.0 - oxy[0];
            let ry = ctx.rim_xy.1 - oxy[1];
            let rl = libm::hypot(rx, ry).max(0.2);
            let shade_x = oxy[0] + (rx / rl) * 0.95;
            let shade_y = oxy[1] + (ry / rl) * 0.95;
            let (zx, zy) = ctx.nav_bounds.clamp(
                base_ax * 0.45 + shade_x * 0.55,
                base_ay * 0.45 + shade_y * 0.55,
            );
            zone_xy = [zx, zy];
        }

        // 3. 若持球人进入己方防区：用统一零和状态价值 V_off(s) 比较“出击压球”与“守住防区”的真实边际收益
        //    （若已有更近队友在防区接缝处紧逼持球人，出击无法降低 V_off 且暴露己方防区，自然避免双人重叠扑球）
        let mut zone_hold_ev = if is_ball_in_my_zone { 0.74_f32 } else { 0.94_f32 };
        if is_ball_in_my_zone {
            let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
            let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
            let h_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
            let stand_off = if z_role == 4 { 0.90 } else { 1.05 };
            let (gx, gy) = ctx.nav_bounds.clamp(
                ctx.handler_xy[0] + (h_to_rim_x / h_len) * stand_off,
                ctx.handler_xy[1] + (h_to_rim_y / h_len) * stand_off,
            );
            let off_lineup = &self.state.team_states[ctx.off_idx].active_lineup_slots;
            let def_lineup = &self.state.team_states[ctx.def_idx].active_lineup_slots;
            let off_players = &self.teams[ctx.off_idx].players;
            let def_players = &self.teams[ctx.def_idx].players;
            let base_state = build_tactical_state_view(
                belief,
                ctx.off_idx,
                ctx.def_idx,
                ctx.has_handler,
                ctx.handler_slot % 5,
                ctx.rim_xy,
                ctx.attack_dir,
                self.state.shot_clock_ds.unwrap_or(self.state.game_clock_ds),
            );
            let mut s_guard = base_state;
            s_guard.def_xy[ctx.pos_idx] = [gx, gy];
            let mut s_zone = base_state;
            s_zone.def_xy[ctx.pos_idx] = zone_xy;
            let v_guard = eval_offensive_state_epv(
                &self.geom,
                &s_guard,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total;
            let v_zone = eval_offensive_state_epv(
                &self.geom,
                &s_zone,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total;
            let mut s_abs = base_state;
            s_abs.def_active[ctx.pos_idx] = false;
            let v_abs = eval_offensive_state_epv(
                &self.geom,
                &s_abs,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            )
            .v_total;
            // 100% 对称 1.0x EPV 标尺：出击压球与守住防区均按真实挽回的边际 EPV 计价
            let saved_guard = (v_abs - v_guard).max(0.0) as f32;
            let saved_zone = (v_abs - v_zone).max(0.0) as f32;
            let ball_pressure_ev = (HALFCOURT_BASE_EPV * 0.50 + saved_guard).clamp(0.45, 1.45);
            zone_hold_ev = (HALFCOURT_BASE_EPV * 0.50 + saved_zone).clamp(0.45, 1.45);
            out.push(Affordance {
                kind: IntentKind::GuardBall,
                target_slot: ctx.handler_slot as u8,
                target_xy: [gx, gy],
                expected_value: ball_pressure_ev,
                spacing_value: 0.0,
                coach_alignment: 0.06,
                risk_cost: 0.04,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        }

        // 4. 联防防区保持 / 随球横移
        let zone_kind = if z_role == 4 {
            IntentKind::HelpRim
        } else {
            IntentKind::DenyPass
        };
        let target_slot = nearest_zone_off
            .map(|(s, _, _)| s as u8)
            .unwrap_or(ctx.handler_slot as u8);
        out.push(Affordance {
            kind: zone_kind,
            target_slot,
            target_xy: zone_xy,
            expected_value: zone_hold_ev,
            spacing_value: 0.0,
            coach_alignment: 0.06,
            risk_cost: 0.03,
            commit_ticks: 4,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED,
        });
    }

    /// M64：全场紧逼后场压迫、边线 2v1 夹击与深位安全卫（0-alloc、180° Home/Away 严格对称）。
    fn push_defense_full_court_press(&self, ctx: &DefenseCtx, out: &mut AffordanceSet) {
        let belief = &self.player_harnesses[ctx.slot].belief;
        let half_w = self.geom.half_width_m;
        let near_sideline = libm::fabs(ctx.handler_xy[1]) > half_w - 3.2
            && ctx.handler_xy[0] * ctx.attack_dir < -0.8;

        // 1. 主防持球人：基于观测速度的前瞻拦截几何（兼顾贴身延误与封中路迫边，避免高速推进下零前瞻被一步过）
        if ctx.is_on_ball {
            let hb = &belief.actors[ctx.handler_slot];
            let h_spd = libm::hypot(hb.vel_xy[0], hb.vel_xy[1]);
            let def_snap = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
            let def_read = (0.5 * f64::from(def_snap.attributes[AttrIdx::PerimeterDefense])
                + 0.5 * f64::from(def_snap.attributes[AttrIdx::HelpDefenseIq]))
                / 99.0;
            let t_lead = if !hb.dribble_gathered && h_spd > 0.8 {
                0.16 + 0.12 * def_read.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let lead_x = ctx.handler_xy[0] + hb.vel_xy[0] * t_lead;
            let lead_y = ctx.handler_xy[1] + hb.vel_xy[1] * t_lead;
            let press_gap = (0.85 + 0.14 * h_spd).clamp(0.85, 1.85);
            let side_push = if lead_y > 1.0e-6 {
                -0.38
            } else if lead_y < -1.0e-6 {
                0.38
            } else {
                -0.38 * ctx.attack_dir
            };
            let (gx, gy) = ctx
                .nav_bounds
                .clamp(lead_x + ctx.attack_dir * press_gap, lead_y + side_push);
            out.push(Affordance {
                kind: IntentKind::GuardBall,
                target_slot: ctx.handler_slot as u8,
                target_xy: [gx, gy],
                expected_value: 1.06,
                spacing_value: 0.0,
                coach_alignment: 0.08,
                risk_cost: 0.04,
                commit_ticks: 3,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT,
            });
            return;
        }

        let coach = &self.coach_intents[ctx.def_idx];
        let z_role = usize::from(coach.zone_roles[ctx.pos_idx]).min(4);
        let press_scheme = coach.press_scheme;

        // 2. 深位安全卫（动态护框轴心 z_role == 4）：守住中场偏本方半场或最深进攻人的篮筐侧，严防长传偷袭
        if z_role == 4 {
            let mut deepest_x = ctx.attack_dir * 1.5;
            let mut deepest_y = 0.0_f64;
            for o_pos in 0..5 {
                let o_slot = ctx.off_idx * 5 + o_pos;
                if !belief.actors[o_slot].active {
                    continue;
                }
                let oxy = belief.actors[o_slot].pos_xy;
                if oxy[0] * ctx.attack_dir > deepest_x * ctx.attack_dir {
                    deepest_x = oxy[0];
                    deepest_y = oxy[1];
                }
            }
            let (sx, sy) = ctx.nav_bounds.clamp(
                (deepest_x + ctx.attack_dir * 3.2).clamp(
                    -self.geom.half_length_m + 1.8,
                    self.geom.half_length_m - 1.8,
                ),
                deepest_y * 0.45,
            );
            out.push(Affordance {
                kind: IntentKind::HelpRim,
                target_slot: ctx.handler_slot as u8,
                target_xy: [sx, sy],
                expected_value: 0.98,
                spacing_value: 0.0,
                coach_alignment: 0.06,
                risk_cost: 0.03,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT,
            });
            return;
        }

        // 3. 边线 2v1 夹击（Run-and-Jump Sideline Trap）：仅由距持球人最近的单一非主防非安全卫防守人上提夹击
        if near_sideline {
            let my_d_h = libm::hypot(
                ctx.my_xy[0] - ctx.handler_xy[0],
                ctx.my_xy[1] - ctx.handler_xy[1],
            );
            if my_d_h < 5.5 {
                let mut is_closest_trapper = true;
                for d_pos in 0..5 {
                    if d_pos == ctx.pos_idx || usize::from(coach.zone_roles[d_pos]).min(4) == 4 {
                        continue;
                    }
                    let d_slot = ctx.def_idx * 5 + d_pos;
                    if !belief.actors[d_slot].active {
                        continue;
                    }
                    if usize::from(ctx.eff_matchups[d_pos]).min(4) == ctx.handler_slot % 5 {
                        continue;
                    }
                    let dd = libm::hypot(
                        belief.actors[d_slot].pos_xy[0] - ctx.handler_xy[0],
                        belief.actors[d_slot].pos_xy[1] - ctx.handler_xy[1],
                    );
                    if dd + 1.0e-6 < my_d_h
                        || ((dd - my_d_h).abs() <= 1.0e-6 && d_pos < ctx.pos_idx)
                    {
                        is_closest_trapper = false;
                        break;
                    }
                }
                if is_closest_trapper {
                    let mid_block_y = if ctx.handler_xy[1] > 1.0e-6 {
                        -0.80
                    } else if ctx.handler_xy[1] < -1.0e-6 {
                        0.80
                    } else {
                        -0.80 * ctx.attack_dir
                    };
                    let (tx, ty) = ctx.nav_bounds.clamp(
                        ctx.handler_xy[0] + ctx.attack_dir * 0.45,
                        ctx.handler_xy[1] + mid_block_y,
                    );
                    out.push(Affordance {
                        kind: IntentKind::GuardBall,
                        target_slot: ctx.handler_slot as u8,
                        target_xy: [tx, ty],
                        expected_value: 1.04,
                        spacing_value: 0.0,
                        coach_alignment: 0.08,
                        risk_cost: 0.05,
                        commit_ticks: 3,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT,
                    });
                }
            }
        }

        // 4. 按 PressScheme 分化非主防外线站位（FullCourtMan 贴防断球 / Zone221 中场拦截 / Diamond1211 中路切断）
        let (dx, dy) = match press_scheme {
            crate::engine::l4_coach::coach_intent::PressScheme::Zone221
                if z_role == 2 || z_role == 3 =>
            {
                let side = if z_role == 2 {
                    ctx.attack_dir
                } else {
                    -ctx.attack_dir
                };
                let mid_x = -ctx.attack_dir * 2.4;
                let mid_y =
                    (side * 3.35 + ctx.handler_xy[1] * 0.25).clamp(-(half_w - 1.0), half_w - 1.0);
                ctx.nav_bounds.clamp(mid_x, mid_y)
            }
            crate::engine::l4_coach::coach_intent::PressScheme::Diamond1211 if z_role == 3 => {
                // 1-2-1-1 中路拦截手：封锁后场中路接应点（破紧逼最核心释放点）
                let mid_x = (-ctx.attack_dir * 4.2 + ctx.handler_xy[0] * 0.25).clamp(
                    -self.geom.half_length_m + 2.0,
                    self.geom.half_length_m - 2.0,
                );
                let mid_y = (ctx.handler_xy[1] * 0.30).clamp(-2.2, 2.2);
                ctx.nav_bounds.clamp(mid_x, mid_y)
            }
            _ => {
                let to_ball_x = ctx.handler_xy[0] - ctx.my_off_xy[0];
                let to_ball_y = ctx.handler_xy[1] - ctx.my_off_xy[1];
                let bl = libm::hypot(to_ball_x, to_ball_y).max(0.2);
                ctx.nav_bounds.clamp(
                    ctx.my_off_xy[0] + (to_ball_x / bl) * 0.85,
                    ctx.my_off_xy[1] + (to_ball_y / bl) * 0.85,
                )
            }
        };
        out.push(Affordance {
            kind: IntentKind::DenyPass,
            target_slot: ctx.my_off_slot as u8,
            target_xy: [dx, dy],
            expected_value: 0.94,
            spacing_value: 0.0,
            coach_alignment: 0.06,
            risk_cost: 0.04,
            commit_ticks: 3,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::PASS_IN_FLIGHT,
        });
    }
}
