//! L3 防守可供性生成（BoxOut / StuntRecover / ContestShot / IntentionalFoul / RotateCloseout / GuardBall / PnR / DenyPass / SwitchAssign / HelpRim）。

use super::shared::{
    compute_paint_tap_out_xy, eval_belief_shot_epv, is_shooting_action_cue, DefenseCtx,
    HelpDecisionMetrics, BASE_POSS_EPV, HALFCOURT_BASE_EPV,
};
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
            && own_paint_ds_early >= 14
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
        let (my_off_three, my_off_speed) = if my_off_r != ROSTER_IDX_NONE {
            let os = &self.teams[off_idx].players[usize::from(my_off_r) % 15];
            (
                f32::from(os.attributes[AttrIdx::ThreePoint]) / 99.0,
                f32::from(os.attributes[AttrIdx::TopSpeed]) / 99.0,
            )
        } else {
            (0.65, 0.70)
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
            my_off_speed,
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
        // 覆盖油漆区护筐位向弱侧底角/翼侧长传（~7.0–9.5m）的飞行期提前扑防，避免收缩 LowMan 被 6m 截断而原地不动
        if my_d_est < 10.5 {
            let mut min_other_def_to_target = 99.0_f64;
            let mut closer_closeout_mate = false;
            for d_pos in 0..5 {
                let d_slot = ctx.def_idx * 5 + d_pos;
                if d_slot == ctx.slot || !belief.actors[d_slot].active {
                    continue;
                }
                let ds = &belief.actors[d_slot];
                let to_t_x = target_xy[0] - ds.pos_xy[0];
                let to_t_y = target_xy[1] - ds.pos_xy[1];
                let td_target = libm::hypot(to_t_x, to_t_y);
                if td_target < min_other_def_to_target {
                    min_other_def_to_target = td_target;
                }
                let closing_v = if td_target > 0.15 {
                    (ds.vel_xy[0] * to_t_x + ds.vel_xy[1] * to_t_y) / td_target
                } else {
                    0.0
                };
                if (td_target + 0.35 < my_d_est)
                    || (closing_v > 1.8
                        && (td_target + 0.25 < my_d_est
                            || (libm::fabs(td_target - my_d_est) <= 0.25 && d_pos < ctx.pos_idx)))
                    || (libm::fabs(td_target - my_d_est) <= 0.20 && d_pos < ctx.pos_idx)
                {
                    closer_closeout_mate = true;
                }
            }

            let landing_unguarded = min_other_def_to_target >= 1.80;
            let is_my_matchup_target = est_recv_slot == Some(ctx.my_off_slot);
            let appropriate_responder = is_my_matchup_target || !closer_closeout_mate;

            if landing_unguarded && appropriate_responder {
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

        // 1v1 射手重力核心公式：
        // 射手三分威胁越高、越靠近外线、己方外线施压越高 -> 贴防间距越紧（~0.85m）；
        // 弱射手 -> 防守人自然退步放投防突破（~1.85m）！
        let base_gap = 1.82
            - f64::from(ctx.shooter_gravity) * 1.02
            - f64::from(coach.perimeter_pressure) * 0.18
            + f64::from(ctx.my_off_speed) * 0.12;
        let own_in_bonus = crate::rules::is_team_in_bonus(
            &self.state.team_states[ctx.def_idx],
            self.state.quarter,
            self.state.game_clock_ds,
            &self.ruleset.fouls,
            1,
        );
        let handler_gathered = my_off_belief.dribble_gathered;
        let bonus_cushion = if own_in_bonus && !handler_gathered {
            0.08
        } else {
            0.0
        };
        let my_dist_rim_onb = libm::hypot(ctx.rim_xy.0 - ctx.my_xy[0], ctx.rim_xy.1 - ctx.my_xy[1]);
        // 仅在已被过掉回追时沿球-筐线小幅前瞻拦截（上限 0.35m），避免主防人无故退放 2.5m 空间
        let recovery_intercept = if !handler_gathered && my_dist_rim_onb > cur_to_rim + 0.10 {
            ((my_dist_rim_onb - cur_to_rim) * 0.35).clamp(0.12, 0.35)
        } else {
            0.0
        };
        let late_clock_tighten = if ctx.adv.situation == CourtSituation::LateClock {
            -0.14
        } else {
            0.0
        };
        let guard_gap = if handler_gathered {
            base_gap.clamp(0.74, 0.82)
        } else {
            (base_gap + bonus_cushion + recovery_intercept + late_clock_tighten).clamp(0.78, 1.85)
        }
        .min(to_rim_len * 0.72);
        // M11 持球战术卡位（Shading）：沿垂直于 (ux, uy) 的边线切向施加偏移（底角不压缩护球距，且严格满足 180° 旋转对称）
        let (shade_x, shade_y) = if !handler_gathered && libm::fabs(ctx.my_off_xy[1]) > 2.2 {
            let side = if ctx.my_off_xy[1] >= 0.0 { 1.0 } else { -1.0 };
            let (tx, ty) = (ctx.attack_dir * side * -uy, ctx.attack_dir * side * ux);
            let shade_mag = if coach.pnr_blitz_bias >= 0.55
                || (coach.perimeter_pressure >= 0.72 && coach.pnr_drop_bias < 0.52)
            {
                // 封中路迫边（Ice）：防守人向中轴切向偏半步
                -0.26
            } else if coach.pnr_drop_bias >= 0.52 {
                // 封底线赶中路（Funnel to RimAnchor）：防守人向边线切向偏半步
                0.22
            } else {
                0.0
            };
            (tx * shade_mag, ty * shade_mag)
        } else {
            (0.0, 0.0)
        };
        let (gx, gy) = ctx.nav_bounds.clamp(
            lead_off_x + ux * guard_gap + shade_x,
            lead_off_y + uy * guard_gap + shade_y,
        );
        let guard_xy = [gx, gy];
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
        out.push(Affordance {
            kind: IntentKind::GuardBall,
            target_slot: ctx.my_off_slot as u8,
            target_xy: guard_xy,
            expected_value: BASE_POSS_EPV * 0.86,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.05 + screen_collision_risk,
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
                risk_cost: 0.10 + if own_in_bonus { 0.06 } else { 0.0 },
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
                risk_cost: ctx.shooter_gravity * 0.30 + late_clock_over_bias,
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

        let to_rim_x = ctx.rim_xy.0 - off_lead_x;
        let to_rim_y = ctx.rim_xy.1 - off_lead_y;
        let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
        let ux = to_rim_x / to_rim_len;
        let uy = to_rim_y / to_rim_len;

        // 基础无球站位：由传球飞行时间 × 防守扑防可达距离反推强侧一传位三分射手最大安全间距，避免 1.89–2.45m 放空
        let dist_off_to_ball = libm::hypot(
            off_lead_x - ctx.handler_xy[0],
            off_lead_y - ctx.handler_xy[1],
        );
        let pass_flight_t = (dist_off_to_ball / 15.5).clamp(0.15, 0.65);
        let closeout_reach = pass_flight_t * 4.2;
        // 球-你-人（Ball-You-Man）弱侧安全间隙：离球越远、传球飞行越久且对位投手引力越弱，防守人可安全沉入协防三角
        let weak_grav_scale = (1.0 - f64::from(ctx.shooter_gravity) * 0.52).clamp(0.42, 1.0);
        let weak_side_gap =
            (((dist_off_to_ball - 4.8).max(0.0) * 0.20) * weak_grav_scale).min(1.20);
        let base_off_gap = 2.12
            - f64::from(ctx.shooter_gravity) * 1.28
            - f64::from(coach.perimeter_pressure) * 0.22
            + weak_side_gap;
        let pass_prox = ((8.5 - dist_off_to_ball) / 3.0).clamp(0.0, 1.0);
        let grav_weight = ((f64::from(ctx.shooter_gravity) - 0.32) / 0.45).clamp(0.0, 1.0);
        let tight_cap = (0.90 + closeout_reach * (1.0 - f64::from(ctx.shooter_gravity) * 0.72))
            .clamp(0.90, 1.60);
        let one_pass_blend = pass_prox * grav_weight;
        let one_pass_cap = 3.15 * (1.0 - one_pass_blend) + tight_cap * one_pass_blend;
        let off_gap = base_off_gap
            .min(one_pass_cap)
            .clamp(0.88, 3.15)
            .min(to_rim_len * 0.74);
        // 微微向球-筐方向偏置（帮助视野兼顾人与球）
        let to_ball_x = ctx.handler_xy[0] - off_lead_x;
        let to_ball_y = ctx.handler_xy[1] - off_lead_y;
        let to_ball_len = libm::hypot(to_ball_x, to_ball_y).max(0.2);
        let own_paint_ds = self.state.players[usize::from(ctx.roster)].paint_timer_ds;
        let (mut raw_sx, mut raw_sy) = (
            off_lead_x + ux * off_gap * 0.78 + (to_ball_x / to_ball_len) * off_gap * 0.22,
            off_lead_y + uy * off_gap * 0.78 + (to_ball_y / to_ball_len) * off_gap * 0.22,
        );
        // 转换护筐原则（Protect Basket）：球尚在推进转换阶段且己方对位人远远拖在球后时，
        // 已退防到前场的无球防守人优先保护禁区与球-筐走廊，绝不离开篮下跑去中场盯防拖尾非威胁点
        let handler_dist_rim_ob = libm::hypot(
            ctx.rim_xy.0 - ctx.handler_xy[0],
            ctx.rim_xy.1 - ctx.handler_xy[1],
        );
        let in_transition_push = handler_dist_rim_ob > self.geom.three_arc_radius_m + 1.2;
        let trans_ramp =
            ((handler_dist_rim_ob - (self.geom.three_arc_radius_m + 1.2)) / 2.2).clamp(0.0, 1.0);
        if in_transition_push
            && (to_rim_len > handler_dist_rim_ob + 1.5 || ctx.shell.role == ShellRole::LowMan)
        {
            let paint_guard_x = ctx.rim_xy.0 - ctx.attack_dir * 2.65;
            let paint_guard_y =
                (ctx.handler_xy[1] * 0.35 + ctx.my_off_xy[1] * 0.18).clamp(-2.4, 2.4);
            let protect_pull = if ctx.shell.role == ShellRole::LowMan {
                // 转换护筐仍须尊重已提前落位三分线内的射手：
                // 拖尾/非射手 -> 优先保护篮筐；球已推进至前场附近且射手已先期落位三分线 -> 平滑按射手引力收紧外线对位，避免阶跃跳变或后场推进误放空篮下。
                let ahead_range_ramp =
                    ((self.geom.three_arc_radius_m + 1.8 - to_rim_len) / 1.8).clamp(0.0, 1.0);
                let ahead_of_ball_ramp = ((handler_dist_rim_ob - to_rim_len) / 1.5).clamp(0.0, 1.0);
                let ball_fc_ramp = ((14.5 - handler_dist_rim_ob) / 3.0).clamp(0.0, 1.0);
                let shooter_home_factor = ahead_range_ramp * ahead_of_ball_ramp * ball_fc_ramp;
                let shooter_home_target =
                    (1.0 - f64::from(ctx.shooter_gravity) * 0.72).clamp(0.22, 1.0);
                let shooter_home_scale = 1.0 + (shooter_home_target - 1.0) * shooter_home_factor;
                0.76 * trans_ramp * shooter_home_scale
            } else {
                ((to_rim_len - handler_dist_rim_ob - 1.5) / 4.5).clamp(0.0, 0.80) * trans_ramp
            };
            raw_sx = raw_sx * (1.0 - protect_pull) + paint_guard_x * protect_pull;
            raw_sy = raw_sy * (1.0 - protect_pull) + paint_guard_y * protect_pull;
        }

        // NailHelper 向罚球线钉子位适度内收；LowMan 在弱侧二传位建立真实护筐三角（受跨场传球飞行时间约束，
        // 并按 1.0 - trans_ramp 连续过渡，消除转换/半场边界处的目标跳变与双重拉拽）
        let halfcourt_blend = 1.0 - trans_ramp;
        let help_agg_scale = 0.75 + f64::from(coach.help_aggressiveness) * 0.45;
        let active_help_threat = ctx.handler_is_driving
            || ctx.shell.handler_beat_primary
            || ctx.shell.rim_help_triggered;
        if ctx.shell.role == ShellRole::NailHelper {
            // 罚球线钉子位收口：无主动突破/护筐威胁时保持外线扑防距离，突破或护筐触发时再深收封锁中路
            let nail_scale = if active_help_threat { 0.68 } else { 0.28 };
            let nail_pull = ((1.0 - f64::from(ctx.shooter_gravity) * 0.45).clamp(0.28, 0.76)
                * nail_scale
                * help_agg_scale)
                .clamp(0.0, 0.70)
                * halfcourt_blend;
            raw_sx = raw_sx * (1.0 - nail_pull) + ctx.shell.nail_xy[0] * nail_pull;
            raw_sy = raw_sy * (1.0 - nail_pull) + ctx.shell.nail_xy[1] * nail_pull;
        } else if ctx.shell.role == ShellRole::LowMan && ctx.my_off_xy[0] * ctx.attack_dir > 1.0 {
            let ball_far = ((dist_off_to_ball - 3.8) / 4.2).clamp(0.22, 1.0);
            let grav_relax = (1.0 - f64::from(ctx.shooter_gravity) * 0.42).clamp(0.42, 0.90);
            let drive_mult = if active_help_threat { 0.88 } else { 0.36 };
            let frontcourt_ramp = ((ctx.my_off_xy[0] * ctx.attack_dir - 1.0) / 1.5).clamp(0.0, 1.0);
            let sink_pull = (ball_far * grav_relax * drive_mult * help_agg_scale).clamp(0.16, 0.76)
                * halfcourt_blend
                * frontcourt_ramp;
            let low_anchor_x = ctx.rim_xy.0 - ctx.attack_dir * 2.25;
            raw_sx = raw_sx * (1.0 - sink_pull) + low_anchor_x * sink_pull;
            raw_sy *= 1.0 - sink_pull * 0.75;
        }
        // 半场无球最大安全脱离半径约束（平稳半场严格收紧，防止静置内收漏射手；仅在真实突破/护筐威胁时放宽协防半径）
        if halfcourt_blend > 0.0 {
            let base_leash = (2.45 - f64::from(ctx.shooter_gravity) * 0.95).clamp(1.50, 2.45);
            let far_ramp = ((dist_off_to_ball - 5.0) / 3.8).clamp(0.0, 1.0);
            let max_help_leash = if ctx.shell.role == ShellRole::LowMan {
                let low_far_ramp = ((dist_off_to_ball - 3.8) / 2.2).clamp(0.0, 1.0);
                let low_cap = if active_help_threat { 4.65 } else { 3.35 };
                let low_leash =
                    (low_cap - f64::from(ctx.shooter_gravity) * 0.85).clamp(2.45, low_cap);
                base_leash + (low_leash - base_leash) * low_far_ramp
            } else if ctx.shell.role == ShellRole::NailHelper {
                let nail_cap = if active_help_threat { 3.55 } else { 2.95 };
                let nail_leash =
                    (nail_cap - f64::from(ctx.shooter_gravity) * 0.75).clamp(2.15, nail_cap);
                base_leash + (nail_leash - base_leash) * far_ramp.max(0.45)
            } else {
                let weak_cap = if active_help_threat { 3.25 } else { 2.85 };
                let weak_leash =
                    (weak_cap - f64::from(ctx.shooter_gravity) * 0.75).clamp(2.10, weak_cap);
                base_leash + (weak_leash - base_leash) * far_ramp
            };
            let dx_off = raw_sx - off_lead_x;
            let dy_off = raw_sy - off_lead_y;
            let d_off = libm::hypot(dx_off, dy_off);
            if d_off > max_help_leash {
                let scale = max_help_leash / d_off;
                let clamped_x = off_lead_x + dx_off * scale;
                let clamped_y = off_lead_y + dy_off * scale;
                raw_sx = raw_sx * (1.0 - halfcourt_blend) + clamped_x * halfcourt_blend;
                raw_sy = raw_sy * (1.0 - halfcourt_blend) + clamped_y * halfcourt_blend;
            }
        }
        // 回场规则约束（NBA Rule 10 Sec IX）：球权已进入前场后，进攻方不可合法回传后场；
        // 若对位人（或视野外过期信念）滞留对方后场，防守人固守己方前场护筐/钉子位，绝不反向奔回对方后场追防无威胁点
        if self.state.ball_in_frontcourt && off_lead_x * ctx.attack_dir < 0.5 {
            raw_sx = ctx.rim_xy.0 - ctx.attack_dir * 3.80;
            raw_sy = (ctx.handler_xy[1] * 0.25).clamp(-2.2, 2.2);
        }
        // 无球主动顶防（Bump the Cutter）：对位进攻人高速空切冲筐时提前半步抢占切入线给予身体对抗
        let off_b_cut = &belief.actors[ctx.my_off_slot];
        if off_b_cut.active {
            let cut_v_rim = off_b_cut.vel_xy[0] * ux + off_b_cut.vel_xy[1] * uy;
            let d_me_to_off = libm::hypot(off_lead_x - ctx.my_xy[0], off_lead_y - ctx.my_xy[1]);
            if cut_v_rim > 1.8 && d_me_to_off < 2.4 && to_rim_len > 2.0 {
                let extra_lead = (0.16 - off_t_lead).max(0.0);
                let (bump_x, bump_y) = ctx.nav_bounds.clamp(
                    off_lead_x + off_b_cut.vel_xy[0] * extra_lead,
                    off_lead_y + off_b_cut.vel_xy[1] * extra_lead,
                );
                raw_sx = raw_sx * 0.35 + bump_x * 0.65;
                raw_sy = raw_sy * 0.35 + bump_y * 0.65;
            }
        }
        // M11 防守壳层最小间距不变量：非夹击/非换防态时，若无球选位与己方协防队友落点 < 1.85m 则做温和排斥拉开
        let mut sep_x = 0.0_f64;
        let mut sep_y = 0.0_f64;
        for d_pos in 0..5 {
            let d_slot = ctx.def_idx * 5 + d_pos;
            if d_slot == ctx.slot || !belief.actors[d_slot].active {
                continue;
            }
            let dxy = belief.actors[d_slot].pos_xy;
            let dx = raw_sx - dxy[0];
            let dy = raw_sy - dxy[1];
            let dd = libm::hypot(dx, dy);
            if dd < 1.85 {
                let (sux, suy) = if dd > 0.08 {
                    (dx / dd, dy / dd)
                } else {
                    (
                        0.0,
                        ctx.attack_dir * if (ctx.slot % 5) > d_pos { 1.0 } else { -1.0 },
                    )
                };
                let push = (1.85 - dd) * 0.45;
                sep_x += sux * push;
                sep_y += suy * push;
            }
        }
        let (sx, sy) = ctx.nav_bounds.clamp(raw_sx + sep_x, raw_sy + sep_y);
        let mut stay_xy = [sx, sy];
        if own_paint_ds >= 15
            && self.geom.footprint_intersects_paint(
                stay_xy[0],
                stay_xy[1],
                ctx.attack_dir,
                0.0,
                0.35,
            )
        {
            let clear_y = (self.geom.paint_width_m * 0.5 + 0.65).min(ctx.nav_bounds.max_y);
            let side_y = if ctx.my_xy[1] >= 0.0 {
                clear_y
            } else {
                -clear_y
            };
            stay_xy[1] = side_y;
        }

        // 留守外线锁射手（DenyPass / StayHome）：锚定对位人的真实信念出手 EPV 与射手引力，读秒末段外线贴锁加成
        let off_threat_anchor = if ctx.my_off_shot_epv > 0.05 {
            ctx.my_off_shot_epv.clamp(0.45, 1.45) * 0.42 + ctx.shooter_gravity * 0.28
        } else {
            ctx.shooter_gravity * 0.42
        };
        let late_stay_bonus = if ctx.adv.situation == CourtSituation::LateClock {
            0.08_f32
        } else {
            0.0_f32
        };
        let stay_value = HALFCOURT_BASE_EPV * 0.56 + off_threat_anchor + late_stay_bonus;
        out.push(Affordance {
            kind: IntentKind::DenyPass,
            target_slot: ctx.my_off_slot as u8,
            target_xy: stay_xy,
            expected_value: stay_value,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.04,
            commit_ticks: 7,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::HANDLER_DRIVING
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED,
        });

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

        // M9-D DeadDribble 停球紧逼/短夹击：仅在近身（< 2.6m）且读秒/高压/近筐战术成立时上抢，避免无端弃防外线射手
        if ctx.has_handler
            && belief.actors[ctx.handler_slot].dribble_gathered
            && ctx.shooter_gravity < 0.58
            && (ctx.adv.situation == CourtSituation::LateClock
                || coach.perimeter_pressure > 0.62
                || handler_dist_rim_ob < 4.5)
        {
            let d_me_to_h = libm::hypot(
                ctx.my_xy[0] - ctx.handler_xy[0],
                ctx.my_xy[1] - ctx.handler_xy[1],
            );
            if d_me_to_h > 1.2 && d_me_to_h < 2.6 {
                let (tx, ty) = ctx.nav_bounds.clamp(
                    ctx.handler_xy[0] * 0.68 + ctx.my_off_xy[0] * 0.32,
                    ctx.handler_xy[1] * 0.68 + ctx.my_off_xy[1] * 0.32,
                );
                out.push(Affordance {
                    kind: IntentKind::GuardBall,
                    target_slot: ctx.handler_slot as u8,
                    target_xy: [tx, ty],
                    expected_value: BASE_POSS_EPV * 0.94,
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: 0.08 + ctx.shooter_gravity * 0.24,
                    commit_ticks: 3,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED,
                });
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
                let xout_eligible =
                    ctx.shell.role == ShellRole::WeakSidePerimeter || d_to_vac < 6.8;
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

        // 面对突破/内线威胁/公开挡拆与顺下信号的壳层分工协防博弈（杜绝全队同时向球收缩）
        let drive_threat = ctx.shell.rim_help_triggered
            || ctx.shell.handler_penetrating_perimeter
            || guarding_called_screener
            || guarding_active_screener
            || ctx.my_off_slip_or_roll
            || ctx.any_roller_visible;
        if drive_threat {
            let metrics = self.compute_help_decision_metrics(ctx, own_paint_ds);
            self.push_defense_help_and_stunt(
                ctx,
                &metrics,
                guarding_called_screener || guarding_active_screener,
                dist_off_to_ball,
                out,
            );
        }
    }

    fn compute_help_decision_metrics(
        &self,
        ctx: &DefenseCtx,
        own_paint_ds: u16,
    ) -> HelpDecisionMetrics {
        let belief = &self.player_harnesses[ctx.slot].belief;
        let snap = &self.teams[ctx.def_idx].players[usize::from(ctx.roster) % 15];
        let handler_dist_rim = libm::hypot(
            ctx.rim_xy.0 - ctx.handler_xy[0],
            ctx.rim_xy.1 - ctx.handler_xy[1],
        );
        let help_iq = f32::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
        let blk = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
        let my_dist_rim = libm::hypot(ctx.rim_xy.0 - ctx.my_xy[0], ctx.rim_xy.1 - ctx.my_xy[1]);
        let rim_reachability = ((7.5 - my_dist_rim).max(0.0) / 6.0) as f32;
        // 持球人威胁强度：融合距筐几何推进与防守方对持球人的真实信念出手 EPV（对称阅读进攻威胁）
        let dist_threat_scale = ((14.0 - handler_dist_rim) / 8.0).clamp(0.15, 1.0) as f32;
        let epv_threat_lift =
            ((ctx.handler_shot_epv - HALFCOURT_BASE_EPV) * 0.22).clamp(-0.12, 0.22);
        let threat_intensity = (if ctx.handler_is_driving {
            0.85_f32 * dist_threat_scale
        } else {
            ((5.5 - handler_dist_rim) / 4.0).clamp(0.2, 0.8) as f32
        } + epv_threat_lift)
            .clamp(0.10, 1.05);

        // 放空自己对位射手的期望失分代价：以对位人真实接球投篮 EPV 与射手引力共同计价
        let epv_leave_term = if ctx.my_off_shot_epv > 0.05 {
            (ctx.my_off_shot_epv * 0.52).clamp(0.18, 0.92)
        } else {
            ctx.shooter_gravity * ctx.shooter_gravity * 0.92
        };
        let leave_shooter_cost = (0.55 * epv_leave_term
            + 0.45 * (ctx.shooter_gravity * ctx.shooter_gravity * 0.92))
            .clamp(0.05, 1.05);

        // 自身油漆区计时意识（NBA 防守三秒违例代价 ≈ 1 罚 + 对手球权，超过 1.6s 时自然拉出禁区重置）
        let def_3s_risk = if own_paint_ds >= 16 {
            ((f32::from(own_paint_ds) - 14.0) * 0.14).min(1.60)
        } else {
            0.0
        };

        // 去中心化护框协防去重（仅读 WorldBelief，不偷读队友意图）：
        // 若已有更近队友处于护框位或正向篮筐收缩，显著衰减自身 HelpRim 效用，根除多人扎堆油漆区
        let mut rim_helpers_closer = 0u8;
        let handler_off_pos = ctx.handler_slot % 5;
        for d_pos in 0..5 {
            let d_slot = ctx.def_idx * 5 + d_pos;
            if d_slot == ctx.slot
                || !belief.actors[d_slot].active
                || (ctx.has_handler
                    && usize::from(ctx.eff_matchups[d_pos]).min(4) == handler_off_pos)
            {
                continue;
            }
            let ds = &belief.actors[d_slot];
            let to_rim_dx = ctx.rim_xy.0 - ds.pos_xy[0];
            let to_rim_dy = ctx.rim_xy.1 - ds.pos_xy[1];
            let td_rim = libm::hypot(to_rim_dx, to_rim_dy);
            let vel_to_rim = if td_rim > 0.2 {
                (ds.vel_xy[0] * to_rim_dx + ds.vel_xy[1] * to_rim_dy) / td_rim
            } else {
                0.0
            };
            if td_rim + 0.35 < my_dist_rim && (td_rim < 3.4 || (td_rim < 5.0 && vel_to_rim > 0.8)) {
                rim_helpers_closer += 1;
            }
        }
        let help_dup_pen = (f32::from(rim_helpers_closer) * 0.58).min(1.20);

        HelpDecisionMetrics {
            help_iq,
            blk,
            rim_reachability,
            handler_dist_rim,
            threat_intensity,
            leave_shooter_cost,
            def_3s_risk,
            rim_helpers_closer,
            help_dup_pen,
        }
    }

    fn push_defense_help_and_stunt(
        &self,
        ctx: &DefenseCtx,
        metrics: &HelpDecisionMetrics,
        guarding_active_screener: bool,
        dist_off_to_ball: f64,
        out: &mut AffordanceSet,
    ) {
        let mem = &self.player_harnesses[ctx.slot].memory;
        let coach = &self.coach_intents[ctx.def_idx];

        // A. HelpRim（深度协防护框）：首要职责归属弱侧 LowMan（或掩护者主防/应急无护框者补位），
        //    强侧一传位与弱侧外线射手盯防者严守外线纪律，不盲目收缩油漆区。
        let allow_help_rim = match ctx.shell.role {
            ShellRole::LowMan => {
                ctx.shell.rim_help_triggered
                    || ctx.shell.handler_beat_primary
                    || guarding_active_screener
                    || ctx.my_off_slip_or_roll
            }
            ShellRole::NailHelper => {
                guarding_active_screener
                    || ctx.my_off_slip_or_roll
                    || (metrics.rim_helpers_closer == 0
                        && metrics.handler_dist_rim < 4.2
                        && (ctx.shell.handler_beat_primary || metrics.handler_dist_rim < 3.4))
            }
            ShellRole::StrongSideDeny => {
                guarding_active_screener
                    || ctx.my_off_slip_or_roll
                    || (metrics.rim_helpers_closer == 0
                        && metrics.handler_dist_rim < 3.0
                        && ctx.shell.handler_beat_primary)
            }
            ShellRole::WeakSidePerimeter => {
                guarding_active_screener
                    || ctx.my_off_slip_or_roll
                    || (metrics.rim_helpers_closer == 0
                        && metrics.handler_dist_rim < 3.6
                        && (ctx.shell.handler_beat_primary || metrics.handler_dist_rim < 3.0))
            }
            ShellRole::OnBall => false,
        };
        let my_off_actor = &self.player_harnesses[ctx.slot].belief.actors[ctx.my_off_slot];
        let screener_set_ramp = if guarding_active_screener
            && my_off_actor.active
            && my_off_actor.action_cue == PlayerActionState::SetScreen as u8
        {
            (1.0 - f32::from(my_off_actor.staleness_ticks) * 0.25).clamp(0.0, 1.0)
        } else {
            0.0_f32
        };
        if allow_help_rim {
            // 真实挡拆 Drop 沉退站位（C⁰ 连续、180° 对称）：
            // 对位掩护大个时按持球人距筐距离、Drop 偏置与掩护人顺下距筐进度平滑构建 [1.65m, 3.65m] Drop 口袋，
            // 兼顾干扰急停中投/抛投与保护顺下扣篮；持球人深入或掩护人顺下逼近篮筐时连续回缩至 1.65m 护筐位。
            let my_off_dist_rim = libm::hypot(
                ctx.rim_xy.0 - ctx.my_off_xy[0],
                ctx.rim_xy.1 - ctx.my_off_xy[1],
            );
            let roll_retract_ramp = if ctx.my_off_slip_or_roll {
                ((my_off_dist_rim - 3.0) / 2.2).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let drop_blend = if guarding_active_screener {
                let perim_ramp = ((metrics.handler_dist_rim - 4.2) / 3.5).clamp(0.0, 1.0);
                let drop_scale = ((f64::from(coach.pnr_drop_bias) - 0.25) / 0.45).clamp(0.0, 1.0);
                perim_ramp * drop_scale * roll_retract_ramp
            } else {
                0.0
            };
            let drop_pocket_depth = 1.65 + drop_blend * 2.00;
            let drop_y_scale = 0.35 + 0.13 * drop_blend;
            let (hrx, hry) = ctx.nav_bounds.clamp(
                ctx.rim_xy.0 - ctx.attack_dir * drop_pocket_depth,
                (ctx.handler_xy[1] * drop_y_scale).clamp(-2.4, 2.4),
            );
            let help_rim_xy = [hrx, hry];
            let pnr_drop_awareness = if guarding_active_screener { 0.18 } else { 0.0 };
            let roller_tag_awareness = if ctx.my_off_slip_or_roll {
                0.16_f32
            } else if ctx.any_roller_visible {
                0.10_f32 * metrics.rim_reachability
            } else {
                0.0
            };
            // 空门护筐真实 EPV 差值：篮下无人护筐时的空篮期望 (~1.38 PPP) 显著高于横传弱侧底角三分 (~0.96 PPP)，
            // 持球人越接近篮筐且油漆区无更近协防人时，LowMan 与应急补位人的护筐边际收益连续上升。
            let empty_paint_urgency =
                if metrics.rim_helpers_closer == 0 && ctx.shell.rim_help_triggered {
                    let prox = ((5.8 - metrics.handler_dist_rim).clamp(0.0, 3.8) / 3.8) as f32;
                    let beat_boost = if ctx.shell.handler_beat_primary {
                        0.16_f32
                    } else {
                        0.0
                    };
                    if ctx.shell.role == ShellRole::LowMan {
                        0.22 + prox * 0.36 + beat_boost
                    } else {
                        prox * 0.30 + beat_boost
                    }
                } else if ctx.shell.role == ShellRole::LowMan && ctx.shell.rim_help_triggered {
                    0.12_f32
                } else {
                    0.0
                };
            let transition_rim_urgency = if ctx.adv.situation == CourtSituation::Transition
                && ctx.shell.role == ShellRole::LowMan
                && metrics.handler_dist_rim < 9.5
            {
                0.14_f32
            } else {
                0.0_f32
            };
            let help_rim_benefit = 0.55
                + metrics.threat_intensity * 0.52
                + metrics.rim_reachability * 0.25
                + metrics.blk * 0.16
                + metrics.help_iq * 0.12
                + pnr_drop_awareness
                + roller_tag_awareness
                + empty_paint_urgency
                + transition_rim_urgency;
            // 边际 EPV 权衡：当 LowMan（或空门应急补位人）面对无人补防的直杀篮下时，
            // 放空弱侧射手的真实边际敞口经横传风险与 X-Out 轮转折扣后低于目送空篮，坚决收缩护筐。
            // 连续应急斜坡：主防失位或持球人逼近篮下 3.0m 时完全启动护筐折扣；
            // 主防未失位且球在 4.0m 外时保持高放空代价，避免为夹击已被控制的突破手而白放底角顶级射手，同时消除 3.2m 边界跳变。
            let emergency_blend = if ctx.shell.handler_beat_primary {
                1.0_f32
            } else {
                ((4.0 - metrics.handler_dist_rim) / 1.0).clamp(0.0, 1.0) as f32
            };
            let help_leave_cost = if metrics.rim_helpers_closer == 0 && ctx.shell.rim_help_triggered
            {
                if ctx.shell.role == ShellRole::LowMan {
                    let (emerg_m, contain_m) = if ctx.shell.weak_side_xout_ready {
                        (0.22_f32, 0.62_f32)
                    } else {
                        (0.32_f32, 0.78_f32)
                    };
                    metrics.leave_shooter_cost
                        * (contain_m + (emerg_m - contain_m) * emergency_blend)
                } else {
                    metrics.leave_shooter_cost * 0.42
                }
            } else {
                // 对位掩护人正在定桩设障而非底角等球投三分，执行 Drop 沉退时的外线放空边际代价随可见度连续折扣
                metrics.leave_shooter_cost * (0.65 - 0.40 * screener_set_ramp)
            };
            out.push(Affordance {
                kind: IntentKind::HelpRim,
                target_slot: ctx.handler_slot as u8,
                target_xy: help_rim_xy,
                expected_value: help_rim_benefit,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: help_leave_cost
                    + mem.foul_trouble_caution * 0.12
                    + metrics.def_3s_risk
                    + metrics.help_dup_pen,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // B. StuntRecover（假协防/钉子位延误回撤）：首要由 NailHelper 在突破越过外线平面时触发，
        //    其余角色仅在面对掩护延误或强侧近距离突破时触发，杜绝无球防守人原地乱晃。
        let allow_stunt = match ctx.shell.role {
            ShellRole::NailHelper => {
                ctx.shell.handler_penetrating_perimeter || guarding_active_screener
            }
            ShellRole::LowMan => {
                ctx.shell.handler_penetrating_perimeter
                    || guarding_active_screener
                    || ctx.any_roller_visible
            }
            ShellRole::StrongSideDeny => {
                guarding_active_screener
                    || (ctx.shell.handler_penetrating_perimeter
                        && metrics.handler_dist_rim < 4.5
                        && dist_off_to_ball < 4.2)
            }
            ShellRole::WeakSidePerimeter => guarding_active_screener || ctx.any_roller_visible,
            ShellRole::OnBall => false,
        };
        if allow_stunt {
            let (stx, sty) = if ctx.shell.role == ShellRole::NailHelper && !guarding_active_screener
            {
                ctx.nav_bounds.clamp(
                    ctx.my_off_xy[0] * 0.45
                        + ctx.shell.nail_xy[0] * 0.35
                        + ctx.handler_xy[0] * 0.20,
                    ctx.my_off_xy[1] * 0.45
                        + ctx.shell.nail_xy[1] * 0.35
                        + ctx.handler_xy[1] * 0.20,
                )
            } else if guarding_active_screener {
                // 挡拆高延误/夹击（High Show / Blitz）：随 pnr_blitz_bias 平滑前顶至掩护上沿（持球人近筐侧 1.05m），
                // 真正延误持球人出球并迫使短顺下，而非滞留在掩护人身后
                let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
                let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
                let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
                let hedge_x = ctx.handler_xy[0] + (h_to_rim_x / h_to_rim_len) * 1.05;
                let hedge_y = ctx.handler_xy[1] + (h_to_rim_y / h_to_rim_len) * 1.05;
                let soft_x = ctx.my_off_xy[0] * 0.55 + ctx.handler_xy[0] * 0.45;
                let soft_y = ctx.my_off_xy[1] * 0.55 + ctx.handler_xy[1] * 0.45;
                let blitz_ramp = ((f64::from(coach.pnr_blitz_bias) - 0.30) / 0.40).clamp(0.0, 1.0);
                ctx.nav_bounds.clamp(
                    soft_x * (1.0 - blitz_ramp) + hedge_x * blitz_ramp,
                    soft_y * (1.0 - blitz_ramp) + hedge_y * blitz_ramp,
                )
            } else {
                ctx.nav_bounds.clamp(
                    ctx.my_off_xy[0] * 0.55 + ctx.handler_xy[0] * 0.45,
                    ctx.my_off_xy[1] * 0.55 + ctx.handler_xy[1] * 0.45,
                )
            };
            let stunt_xy = [stx, sty];
            let pnr_hedge_awareness = if guarding_active_screener {
                0.18
            } else if ctx.any_roller_visible {
                0.06_f32
            } else {
                0.0
            };
            let stunt_benefit = 0.62
                + metrics.threat_intensity * 0.34
                + metrics.help_iq * 0.14
                + pnr_hedge_awareness;
            let stunt_leave_cost = metrics.leave_shooter_cost * (0.22 - 0.10 * screener_set_ramp);
            out.push(Affordance {
                kind: IntentKind::StuntRecover,
                target_slot: ctx.my_off_slot as u8,
                target_xy: stunt_xy,
                expected_value: stunt_benefit,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: stunt_leave_cost,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }
    }

    /// M63：联防动态随球联动与防区接管（支持 Zone23 / Zone32 / Zone131，0-alloc、180° Home/Away 严格对称）。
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

        // 3. 若持球人进入己方防区：坚决出击 `GuardBall`（持球人篮筐侧 1.05m），压制外线与底角出手
        if is_ball_in_my_zone {
            let h_to_rim_x = ctx.rim_xy.0 - ctx.handler_xy[0];
            let h_to_rim_y = ctx.rim_xy.1 - ctx.handler_xy[1];
            let h_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
            let stand_off = if z_role == 4 { 0.90 } else { 1.05 };
            let (gx, gy) = ctx.nav_bounds.clamp(
                ctx.handler_xy[0] + (h_to_rim_x / h_len) * stand_off,
                ctx.handler_xy[1] + (h_to_rim_y / h_len) * stand_off,
            );
            let ball_pressure_ev = 0.96 + ctx.handler_shot_epv * 0.48;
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
            expected_value: if is_ball_in_my_zone { 0.72 } else { 0.94 },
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
            let (gx, gy) = ctx.nav_bounds.clamp(
                lead_x + ctx.attack_dir * press_gap,
                lead_y + side_push,
            );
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
