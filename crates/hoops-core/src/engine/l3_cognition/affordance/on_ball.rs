//! L3 持球进攻可供性生成（Shoot / Drive / Pass / PostUp / CallScreen / Hold）。

use super::shared::{
    build_tactical_state_view, clock_reset_value, compute_paint_tap_out_xy, eval_belief_shot_epv,
    eval_offensive_state_epv, kinematic_arrival_time_s, pass_lead_factor, scan_pass_lane,
    scan_rim_corridor, situation_reset_value, OnBallCtx, BASE_OREB_RATE,
};
use super::{Affordance, AffordanceSet};
use crate::engine::l1_physics::feasibility;
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind};
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

impl SimulationEngine {
    /// 单一真源：判定 `(passer_slot, receiver_slot)` 是否匹配当前战术步骤中的 `Dho` 持球轴心与绕切接球角色。
    pub(crate) fn is_active_dho_pair(
        &self,
        off_idx: usize,
        passer_slot: usize,
        receiver_slot: usize,
    ) -> bool {
        let Some(tc) = self.tactical_context(off_idx, self.active_offensive_situation(off_idx))
        else {
            return false;
        };
        let Some(step) = self.active_action_step(off_idx) else {
            return false;
        };
        let p_role = tc.role_bindings[passer_slot % 5];
        let r_role = tc.role_bindings[receiver_slot % 5];
        step.primitives.iter().flatten().any(|pr| {
            matches!(
                *pr,
                crate::tactical_ir::CompiledCoopPrimitive::Dho {
                    handler_role,
                    receiver_role,
                    ..
                } if p_role == handler_role && r_role == receiver_role
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn extract_on_ball_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) {
        let ctx = self.build_on_ball_ctx(slot, roster, off_idx, def_idx, attack_dir, rim_xy);
        let legality = self.on_ball_action_legality(roster);
        // 前置合法性掩码：动作后摇/非站稳接球稳定期仅保留 Hold，杜绝“L3 选出动作→执行层静默否决”空转
        if legality.in_action_recovery || legality.unplanted_catch_hold {
            self.push_on_ball_hold(&ctx, out);
            return;
        }
        // 严格保持 AffordanceSet::push() 插入顺序：Shoot -> Drive -> Pass -> PostUp -> CallScreen -> Hold
        if !legality.restricted_03s {
            self.push_on_ball_shoot(&ctx, out);
        }
        // 注意：planted_catch_only_shoot_or_pass 仅表示“接球脚已站稳可零延迟接球投/直传”，
        // 并非禁止突破/背身/叫挡拆（持球人三威胁后即可启动运球）；若此处剥离 Drive/PostUp/CallScreen，
        // 会迫使每次接球在 0.6s 窗口内沦为烫手山芋式连续倒球。
        self.push_on_ball_drive(&ctx, out);
        self.push_on_ball_passes(&ctx, out);
        self.push_on_ball_post_up(&ctx, out);
        self.push_on_ball_call_screen(&ctx, out);
        self.push_on_ball_hold(&ctx, out);
        let read_context = self.offensive_read_context(off_idx, ctx.slot, ctx.sc_ds);
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        // 球员个人出手/突破倾向在 EPV（分/回合）货币上的自然调制幅度（±0.12 PPP，约占联盟均值 10%）
        const TENDENCY_EPV_MODULATION_PPP: f32 = 0.12;
        let tend_cap = TENDENCY_EPV_MODULATION_PPP;
        let shoot_vs_pass_bias = (0.5 - snap.tendencies.pass_vs_shoot as f32) * 2.0 * tend_cap;
        let pullup_vs_drive_bias = (0.5 - snap.tendencies.drive_vs_pullup as f32) * 2.0 * tend_cap;
        let paint_ds = self.state.players[usize::from(roster)].paint_timer_ds;
        let in_paint = self.geom.is_in_paint(ctx.my_xy[0], ctx.my_xy[1], attack_dir, 0.0);
        // 进攻三秒违例风险：建模为延续持球状态的预期球权损失 -P(violation) * possession_value；
        // 仅施加在不会立即离手的动作（Hold / PostUp / CallScreen / 滞留禁区 Drive）上，
        // 立即终结（Shoot）与传球（Pass）不承受该罚项，杜绝禁区 Hold 压过篮下高把握出手。
        let off3s_violation_loss = if in_paint && paint_ds >= 12 {
            let possession_value = situation_reset_value(
                ctx.sc_ds,
                ctx.adv.situation,
                self.coach_intents[off_idx].pace_bias,
                if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
            )
            .max(0.50);
            let p_violation = if ctx.is_gathered {
                ((f64::from(paint_ds) - 12.0) / 14.0).clamp(0.0, 1.0) as f32
            } else {
                let rem_paint_s = (3.0 - f64::from(paint_ds) * 0.1).max(0.0);
                let exit_xy = compute_paint_tap_out_xy(
                    &self.geom,
                    ctx.nav_bounds,
                    ctx.my_xy,
                    attack_dir,
                );
                let exit_dist = libm::hypot(exit_xy[0] - ctx.my_xy[0], exit_xy[1] - ctx.my_xy[1]);
                let exit_spd = (crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(
                    &self.tunables,
                    snap,
                ) * 0.72)
                    .max(1.5);
                let exit_time_s = exit_dist / exit_spd + 0.25;
                let margin_s = rem_paint_s - exit_time_s;
                ((1.0 - margin_s) / 1.2).clamp(0.0, 1.0) as f32
            };
            p_violation * possession_value
        } else {
            0.0
        };
        for affordance in &mut out.items[..out.len] {
            affordance.expected_value += match affordance.kind {
                IntentKind::Shoot => {
                    let memory = self.player_harnesses[ctx.slot].memory;
                    read_context.bias.pullup_3_bias
                        + memory.opp_pnr_under_ema * 0.22
                        + f32::from(memory.pnr_under_streak.min(4)) * 0.025
                        + shoot_vs_pass_bias
                        + pullup_vs_drive_bias
                }
                IntentKind::Drive => {
                    read_context.bias.downhill_drive_bias
                        + ctx.closeout_blowby * 0.18
                        - pullup_vs_drive_bias
                }
                IntentKind::Pass => {
                    let tgt_dist_rim = libm::hypot(
                        ctx.rim_xy.0 - affordance.target_xy[0],
                        ctx.rim_xy.1 - affordance.target_xy[1],
                    );
                    let short_roll_or_release = ctx.my_in_backcourt
                        || ctx.corridor.close_def_count >= 2
                        || ctx.nearby_screener_xy.is_some()
                        || tgt_dist_rim <= 5.5;
                    let pass_read_bias = if short_roll_or_release {
                        read_context.bias.short_roll_pass_bias
                    } else {
                        0.0
                    };
                    pass_read_bias - shoot_vs_pass_bias
                }
                IntentKind::CallScreen => read_context.action_screen_bias,
                IntentKind::PostUp => read_context.bias.post_punish_bias,
                IntentKind::Hold => 0.0,
                _ => 0.0,
            };
            if off3s_violation_loss > 0.0 {
                match affordance.kind {
                    IntentKind::Hold | IntentKind::PostUp | IntentKind::CallScreen => {
                        affordance.risk_cost += off3s_violation_loss;
                    }
                    IntentKind::Drive => {
                        if self.geom.is_in_paint(
                            affordance.target_xy[0],
                            affordance.target_xy[1],
                            attack_dir,
                            0.0,
                        ) {
                            affordance.risk_cost += off3s_violation_loss;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn build_on_ball_ctx(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
    ) -> OnBallCtx {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_xy = belief.actors[slot].pos_xy;
        let mut nav_bounds = self
            .geom
            .inbounds_nav_bounds_xy(feasibility::NAV_MARGIN_X_M, feasibility::NAV_MARGIN_Y_M);
        if self.state.ball_in_frontcourt {
            // 已建立前场球权后，中线成为与边线/底线等价的硬规则边界（回场违例约束）
            if attack_dir > 0.0 {
                nav_bounds.min_x = nav_bounds.min_x.max(0.50);
            } else {
                nav_bounds.max_x = nav_bounds.max_x.min(-0.50);
            }
        }
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
        let my_in_backcourt = my_xy[0] * attack_dir <= 0.65 || self.state.backcourt_8s_timer_ds > 0;
        let bc_urgency = if my_in_backcourt {
            0.42_f32 + (f32::from(self.state.backcourt_8s_timer_ds) / 70.0).clamp(0.0, 1.0) * 0.85
        } else {
            0.0_f32
        };
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let max_shoot_range = (self.geom.three_arc_radius_m + 2.0).max(9.2);
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let set_halfcourt = adv.def_set_index * (1.0 - adv.clock_urgency);
        let no_adv_against_wall = set_halfcourt
            * (1.0 - adv.on_ball_advantage)
            * (0.45 + 0.55 * adv.rim_protection_index);

        let mut def_reach_bonus_m = [0.0_f64; 5];
        for (d_pos, bonus) in def_reach_bonus_m.iter_mut().enumerate() {
            let dr = self.state.team_states[def_idx].active_lineup_slots[d_pos];
            if dr != ROSTER_IDX_NONE {
                let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
                // 以标准外线臂展(~1.03m)和肩半宽(~0.25m)为基准，长臂宽肩防守者扩展真实走廊封堵宽度（L2/L3 SSOT）
                *bonus = crate::physics::pass::defender_reach_bonus_m(
                    d_snap.physical.reach_radius_m(),
                    d_snap.physical.shoulder_half_width_m(),
                );
            }
        }
        let corridor =
            scan_rim_corridor(belief, def_idx, my_xy, rim_xy, dist_rim, &def_reach_bonus_m);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let handle_attr = f32::from(snap.attributes[AttrIdx::BallHandle]) / 99.0;
        let strength_attr = f32::from(snap.attributes[AttrIdx::Strength]) / 99.0;
        let height_cm = snap.physical.height_cm as f32;
        let pass_age = self
            .state
            .sim_tick
            .saturating_sub(self.state.ball.last_pass_completed_tick);

        // 共享扑防速度识别：仅针对真实防守恢复扑防（Closeout 动作态、传球后轮转补位或偏轴斜向扑防），
        // 绝不将正面迎上遏制 Logo 运球人的主防人误判为扑防失衡！
        let def_to_me_x = my_xy[0] - corridor.nearest_def_xy[0];
        let def_to_me_y = my_xy[1] - corridor.nearest_def_xy[1];
        let def_closing_v = if corridor.nearest_def_d > 0.15 {
            ((corridor.nearest_def_vel[0] * def_to_me_x
                + corridor.nearest_def_vel[1] * def_to_me_y)
                / corridor.nearest_def_d)
                .max(0.0)
        } else {
            0.0
        };
        let def_action_closeout = corridor.nearest_def_slot != 0xFF
            && belief.actors[usize::from(corridor.nearest_def_slot)].action_cue
                == PlayerActionState::Closeout as u8;
        let nearest_def_lateral = libm::fabs(
            (corridor.nearest_def_xy[0] - my_xy[0]) * corridor.rim_uy
                - (corridor.nearest_def_xy[1] - my_xy[1]) * corridor.rim_ux,
        );
        let genuine_recovery_closeout = def_action_closeout
            || (def_closing_v > 1.8 && (pass_age <= 12 || nearest_def_lateral > 0.75));
        let closeout_blowby = if dist_rim >= 4.0
            && dist_rim <= self.geom.three_arc_radius_m + 1.2
            && corridor.nearest_def_d < 3.8
            && genuine_recovery_closeout
        {
            let v_term = ((def_closing_v - 1.1) / 3.4).clamp(0.0, 1.0) as f32;
            let d_term = ((3.8 - corridor.nearest_def_d) / 2.6).clamp(0.25, 1.0) as f32;
            (v_term * d_term + if def_action_closeout { 0.18 } else { 0.0 }).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let draw_foul_attr = f32::from(snap.attributes[AttrIdx::DrawFoul]) / 99.0;
        let ft_fatigue =
            crate::rotation::player_fatigue(&self.state.players[usize::from(roster)], &self.tunables);
        let ft_pct = crate::resolve::compute_free_throw_make_prob(
            snap.attributes[AttrIdx::FreeThrow],
            ft_fatigue,
        ) as f32;

        let is_gathered = self.state.players[usize::from(roster)]
            .footwork
            .dribble_status
            == crate::enums::DribbleStatus::Gathered;
        // 严格基于公开身体语言/语音信号与持球突破一步覆盖半径识别掩护协同（零距离魔数）
        let my_drive_step_reach =
            crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(&self.tunables, snap)
                * super::shared::STEP_REACH_HORIZON_S;
        let mut nearby_screener_xy: Option<[f64; 2]> = None;
        let mut nearby_screener_slot: Option<usize> = None;
        let mut approaching_screener = false;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let td = libm::hypot(ts.pos_xy[0] - my_xy[0], ts.pos_xy[1] - my_xy[1]);
            if ts.action_cue == PlayerActionState::SetScreen as u8 && td <= my_drive_step_reach {
                nearby_screener_xy = Some(ts.pos_xy);
                nearby_screener_slot = Some(t_slot);
                approaching_screener = true;
                break;
            }
            if ts.signal_cue == crate::engine::l3_cognition::harness::PublicCue::BallScreen as u8
                && ts.signal_target_slot == slot as u8
            {
                approaching_screener = true;
            }
        }

        // 统一协同等待状态：若本步为 DHO 且我方为持球轴心、接球人正在前场向我绕切且物理可达，记录其位置
        let mut approaching_dho_xy: Option<[f64; 2]> = None;
        if !my_in_backcourt {
            if let (Some(tc), Some(step)) = (
                self.tactical_context(off_idx, self.active_offensive_situation(off_idx)),
                self.active_action_step(off_idx),
            ) {
                let my_role = tc.role_bindings[slot % 5];
                let my_wingspan = snap.physical.wingspan_cm;
                for pr in step.primitives.iter().flatten() {
                    if let crate::tactical_ir::CompiledCoopPrimitive::Dho {
                        handler_role,
                        receiver_role,
                        ..
                    } = *pr
                    {
                        if my_role == handler_role {
                            for p in 0..5 {
                                let s = off_idx * 5 + p;
                                if tc.role_bindings[p] == receiver_role && belief.actors[s].active {
                                    let rr = self.state.team_states[off_idx].active_lineup_slots[p];
                                    if rr == ROSTER_IDX_NONE {
                                        continue;
                                    }
                                    let r_snap = &self.teams[off_idx].players[usize::from(rr) % 15];
                                    let rxy = belief.actors[s].pos_xy;
                                    let reach = crate::engine::l3_cognition::chain_physics::handoff_reach_m(
                                        my_wingspan,
                                        r_snap.physical.wingspan_cm,
                                    );
                                    let d = libm::hypot(rxy[0] - my_xy[0], rxy[1] - my_xy[1]);
                                    let r_speed = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                                        &self.tunables,
                                        r_snap,
                                    );
                                    let eta_ds = u16::from(
                                        crate::engine::l3_cognition::chain_physics::kinematic_eta_ticks(
                                            (d - reach).max(0.0),
                                            r_speed,
                                            1,
                                            40,
                                        ),
                                    );
                                    if d > reach && rxy[0] * attack_dir >= 0.0 && eta_ds < sc_ds {
                                        approaching_dho_xy = Some(rxy);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        OnBallCtx {
            slot,
            roster,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            my_in_backcourt,
            bc_urgency,
            sc_ds,
            max_shoot_range,
            adv,
            no_adv_against_wall,
            corridor,
            three_attr,
            handle_attr,
            strength_attr,
            draw_foul_attr,
            ft_pct,
            height_cm,
            pass_age,
            closeout_blowby,
            is_gathered,
            nearby_screener_xy,
            nearby_screener_slot,
            approaching_screener,
            approaching_dho_xy,
        }
    }

    fn push_on_ball_shoot(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 1. Shoot（单货币物理前向推演）：
        //    直接复用 L2 resolve::compute_shot_probabilities 计算真实出手耗时（篮下 ~0.40s / 接球即投 ~0.46s / 持球干拔 ~0.54s）
        //    下的期望得分（含命中、加罚、犯规罚球与前场篮板二次进攻续值）。
        //    无任何启发式加减分补丁：三分 3 分 vs 长两分 2 分、空位 vs 干扰、非射手低命中率全部由规则与物理直接定价。
        if ctx.my_in_backcourt || ctx.dist_rim > ctx.max_shoot_range {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];
        let p_self = &self.state.players[usize::from(ctx.roster)];

        let is_catch_and_shoot = p_self.dribbles_since_catch == 0 && ctx.pass_age <= 12;
        let is_post_up = p_self.action_state == PlayerActionState::PostBackdown
            || harness.intent.kind == IntentKind::PostUp;
        let clutch = self.state.quarter >= 4
            && self.state.game_clock_ds <= self.tunables.decision.wp_mode_max_game_clock_ds
            && self.state.team_states[ctx.off_idx]
                .score_on_court
                .abs_diff(self.state.team_states[ctx.def_idx].score_on_court)
                <= u16::from(self.tunables.decision.wp_mode_max_abs_score_diff);
        let assist_quality = self.shot_assist_quality(ctx.off_idx, is_catch_and_shoot);
        let fatigue_penalty = crate::rotation::player_fatigue(p_self, &self.tunables);
        let rhythm_score =
            p_self.rhythm_score + self.state.team_states[ctx.off_idx].team_momentum * 0.25;
        // 真实决策到球离手耗时（含认知帧 + GroundPrep + AirRise）：
        // 篮下终结起跳即出手 ~0.40s；外线接球即投 ~0.46s；持球干拔/急停 ~0.54s
        let off_drib_attr = f32::from(snap.attributes[AttrIdx::OffDribbleShot]) / 99.0;
        let release_horizon_s = if ctx.dist_rim <= 2.6 && ctx.corridor.nearest_def_d >= 1.45 {
            // 篮下真正大空位（最近防守人 >=1.45m）可直接垫步快起终结，无需按迎人强起 0.40s 过度外推补防闭合
            0.26
        } else if ctx.dist_rim <= 2.6 {
            0.40
        } else if is_catch_and_shoot {
            if ctx.corridor.nearest_def_d >= 1.50 { 0.36 } else { 0.44 }
        } else if ctx.corridor.nearest_def_d >= 1.65 && (ctx.three_attr >= 0.72 || off_drib_attr >= 0.74) {
            // 面对沉退防突时，高投射球员可顺步快起持球干拔三分/中投
            0.40
        } else {
            0.50
        };

        let eval = eval_belief_shot_epv(
            &self.geom,
            &self.tunables,
            &self.badges,
            self.shot_kinematics.as_ref(),
            &harness.belief,
            &self.state.team_states[ctx.def_idx].active_lineup_slots,
            &self.teams[ctx.def_idx].players,
            ctx.def_idx,
            snap,
            ctx.my_xy,
            [p_self.vx_m_s, p_self.vy_m_s],
            p_self.facing_rad,
            ctx.attack_dir,
            is_catch_and_shoot,
            is_post_up,
            release_horizon_s,
            fatigue_penalty,
            rhythm_score,
            assist_quality,
            clutch,
        );

        let is_airborne_ball =
            p_self.footwork.dribble_status == crate::enums::DribbleStatus::AirborneWithBall;
        // 物理与规则：空中持球必须出手，否则落地走步违例
        let airborne_must_shoot = if is_airborne_ball { 3.0_f32 } else { 0.0 };
        // 未命中（不含被帽失误与犯规）后的前场篮板二次进攻期望得分
        let p_miss = (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
            .clamp(0.0, 1.0);
        let oreb_dist_scale = if ctx.dist_rim <= 3.2 {
            1.0_f32
        } else if ctx.dist_rim >= self.geom.three_arc_radius_m - 0.15 {
            0.62_f32
        } else {
            0.78_f32
        };
        // 篮下被贴防/护筐人卡死时，投丢后的前场篮板并不是无代价“自抢红利”
        let contest_reb_damp = if ctx.dist_rim <= 3.2 {
            ((ctx.corridor.nearest_def_d as f32 - 0.55) / 1.45).clamp(0.25, 1.0)
        } else {
            1.0_f32
        };
        let oreb_ev = p_miss
            * BASE_OREB_RATE
            * oreb_dist_scale
            * contest_reb_damp
            * clock_reset_value(ctx.sc_ds)
            * 0.55;
        let total_epv = eval.epv_pts + oreb_ev + airborne_must_shoot;
        let closeout_shoot_pen = if ctx.closeout_blowby > 0.18 {
            ctx.closeout_blowby * 0.42
        } else {
            0.0
        };
        // 最优停时早段阵地耐心：面对已落位防线且进攻时间充裕（> 12.0s）时，半场外线跳投
        // 相对继续打完半场传导/挡拆战术存在机会成本（转换快攻与篮下终结不受影响）
        let is_three_shot = self.geom.is_three_pointer(ctx.my_xy[0], ctx.my_xy[1], ctx.attack_dir);
        let wide_open_rim = ctx.dist_rim <= 2.4 && (eval.c_geom < 0.32 || p_self.paint_timer_ds >= 12);
        let shoot_iso_exempt = !ctx.my_in_backcourt
            && !is_catch_and_shoot
            && ctx.sc_ds <= 90
            && ctx.corridor.nearest_def_slot != 0xFF
            && {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                    [usize::from(ctx.corridor.nearest_def_slot) % 5];
                dr != ROSTER_IDX_NONE && {
                    let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                    super::shared::eval_iso_matchup_advantage(snap, d_snap) > 0.18
                }
            };
        let early_set_patience_pen = if !is_airborne_ball
            && !wide_open_rim
            && !shoot_iso_exempt
            && ctx.sc_ds > 65
            && ctx.adv.def_set_index > 0.35
            && ctx.corridor.nearest_def_d < if is_three_shot { 2.75 } else { 3.05 }
        {
            let clock_w = ((f32::from(ctx.sc_ds) - 65.0) / 85.0).clamp(0.0, 1.0);
            let ref_d = if is_three_shot { 2.75 } else { 3.05 };
            let contest_w = ((ref_d - ctx.corridor.nearest_def_d) / 1.45).clamp(0.22, 1.0) as f32;
            let zone_early_scale = if ctx.dist_rim <= 2.4 {
                1.48
            } else if is_three_shot {
                0.96
            } else {
                1.18
            };
            let under_punish_exempt = if is_three_shot {
                (1.0 - harness.memory.opp_pnr_under_ema * 1.15).clamp(0.0, 1.0)
            } else {
                1.0
            };
            clock_w * contest_w * ctx.adv.def_set_index * zone_early_scale * under_punish_exempt
        } else {
            0.0
        };

        out.push(Affordance {
            kind: IntentKind::Shoot,
            target_slot: ctx.corridor.nearest_def_slot,
            target_xy: [ctx.rim_xy.0, ctx.rim_xy.1],
            expected_value: (total_epv - closeout_shoot_pen - early_set_patience_pen).max(0.0),
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.0,
            commit_ticks: 2,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
        });
    }

    fn push_on_ball_drive(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 2. Drive（第一性原理多射线运动学前向推演，0-alloc、严格 180° 对称）：
        //    围绕“持球人→篮筐”轴向展开 5 条对称突破射线 [-0.62, -0.31, 0.0, +0.31, +0.62] rad，
        //    对每条射线独立评估物理阻挡截断、真实动力学到达时间 kinematic_arrival_time_s、
        //    L2 到达点终结期望得分（含 Bonus 罚球与前场篮板续值）与运球失误风险 P(tov)，
        //    让借掩护绕行、拒绝掩护（Reject Screen）与动量延续突破从物理场自然涌现。
        if ctx.is_gathered || ctx.dist_rim <= 1.65 {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];
        let p_self = &self.state.players[usize::from(ctx.roster)];

        let to_rim_x = ctx.rim_xy.0 - ctx.my_xy[0];
        let to_rim_y = ctx.rim_xy.1 - ctx.my_xy[1];
        let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.1);
        let ux = to_rim_x / to_rim_len;
        let uy = to_rim_y / to_rim_len;

        // 后场推反击：仅在转换未落位或 8 秒规则紧迫时爆发快推，面对已落位防线让位于受控 Hold 推进
        if ctx.my_in_backcourt {
            let rel_dx = ctx.corridor.nearest_def_xy[0] - ctx.my_xy[0];
            let rel_dy = ctx.corridor.nearest_def_xy[1] - ctx.my_xy[1];
            let along = rel_dx * ux + rel_dy * uy;
            let lateral = libm::fabs(rel_dx * uy - rel_dy * ux);
            let cross = rel_dx * uy - rel_dy * ux;
            let side_sign = if along > 0.15 && lateral < 1.35 {
                if cross > 1.0e-6 {
                    1.0
                } else if cross < -1.0e-6 {
                    -1.0
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let bc_step = (ctx.dist_rim * 0.45).clamp(3.0, 6.0);
            let mut raw_tx = ctx.my_xy[0] + ux * bc_step - uy * side_sign * 0.50;
            let mut raw_ty = ctx.my_xy[1] + uy * bc_step + ux * side_sign * 0.50;
            // 后场推进同样遵守持球人避让非掩护队友走廊（避免与发球人/退防队友同道贴身拥挤）
            for t_pos in 0..5 {
                let t_slot = ctx.off_idx * 5 + t_pos;
                if t_slot == ctx.slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                let vx = txy[0] - ctx.my_xy[0];
                let vy = txy[1] - ctx.my_xy[1];
                let proj = vx * ux + vy * uy;
                if proj > -0.45 && proj < bc_step + 0.8 {
                    let cross_t = vx * uy - vy * ux;
                    let perp_t = libm::fabs(cross_t);
                    if perp_t < 2.25 {
                        let away = if cross_t >= 0.0 { 1.0 } else { -1.0 };
                        let push = (2.25 - perp_t) * 0.85;
                        raw_tx -= uy * away * push;
                        raw_ty += ux * away * push;
                    }
                }
                let d_end = libm::hypot(raw_tx - txy[0], raw_ty - txy[1]);
                if d_end < 2.25 && d_end > 0.05 {
                    let push = (2.25 - d_end) * 0.65;
                    raw_tx += ((raw_tx - txy[0]) / d_end) * push;
                    raw_ty += ((raw_ty - txy[1]) / d_end) * push;
                }
            }
            let (drive_tx, drive_ty) = ctx.nav_bounds.clamp(raw_tx, raw_ty);
            let transition_open = (1.0 - ctx.adv.def_set_index) * 0.22;
            let advance_v = clock_reset_value(ctx.sc_ds.saturating_sub(15)) + transition_open;
            out.push(Affordance {
                kind: IntentKind::Drive,
                target_slot: ctx.corridor.nearest_def_slot,
                target_xy: [drive_tx, drive_ty],
                expected_value: advance_v,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.14 * ctx.adv.def_set_index,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::DEFENDER_OPENED_LANE
                    | abort_flags::ARRIVED_TARGET,
            });
            return;
        }

        let drive_speed_mps =
            crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(&self.tunables, snap);
        let my_max_acc = crate::world_physics::ground_accel_mps2(
            snap.attributes[AttrIdx::Acceleration],
            snap.physical.weight_kg,
        );
        let my_vel = belief.actors[ctx.slot].vel_xy;
        let my_half_w = snap.physical.shoulder_half_width_m();
        let handler_drive_step_reach = drive_speed_mps * super::shared::STEP_REACH_HORIZON_S;
        let paint_front_dist = self.geom.paint_length_m - self.geom.rim_offset_m;
        let deep_arc_dist = self.geom.three_arc_radius_m + handler_drive_step_reach;
        let drive_step = if ctx.dist_rim > deep_arc_dist {
            (ctx.dist_rim * 0.45).clamp(handler_drive_step_reach, paint_front_dist + my_half_w * 4.0)
        } else if ctx.dist_rim < paint_front_dist {
            (ctx.dist_rim - my_half_w * 2.5).clamp(my_half_w * 3.5, handler_drive_step_reach)
        } else {
            (ctx.dist_rim * 0.78).clamp(handler_drive_step_reach * 0.85, paint_front_dist + my_half_w * 2.5)
        };

        let fatigue_penalty = crate::rotation::player_fatigue(p_self, &self.tunables);
        let rhythm_score =
            p_self.rhythm_score + self.state.team_states[ctx.off_idx].team_momentum * 0.25;
        let pnr_read_active =
            ctx.nearby_screener_xy.is_some() && ctx.corridor.close_def_count < 2;

        // 犯规罚球 Bonus 规则价值（进入 Bonus 后突破造犯规直接获得两次罚球期望得分）
        let bonus_active = crate::rules::is_team_in_bonus(
            &self.state.team_states[ctx.def_idx],
            self.state.quarter,
            self.state.game_clock_ds,
            &self.ruleset.fouls,
            1,
        );
        let bonus_ft_ev = if bonus_active && ctx.dist_rim < deep_arc_dist {
            (0.05 + ctx.draw_foul_attr * 0.08) * (2.0 * ctx.ft_pct)
        } else {
            0.0
        };

        const DRIVE_RAY_ANGLES: [f64; 5] = [-0.72, -0.36, 0.0, 0.36, 0.72];
        let mut ray_dirs: [(f64, f64); 7] = [(0.0, 0.0); 7];
        let mut ray_count = 0usize;
        for &theta in &DRIVE_RAY_ANGLES {
            let c = libm::cos(theta);
            let s = libm::sin(theta);
            ray_dirs[ray_count] = (ux * c - uy * s, ux * s + uy * c);
            ray_count += 1;
        }
        let nearby_scr_half_w = ctx
            .nearby_screener_slot
            .and_then(|s_slot| {
                let tr = self.state.team_states[ctx.off_idx].active_lineup_slots[s_slot % 5];
                (tr != ROSTER_IDX_NONE).then(|| {
                    self.teams[ctx.off_idx].players[usize::from(tr) % 15]
                        .physical
                        .screen_half_width_m()
                })
            })
            .unwrap_or(my_half_w);
        // 当身侧已有站稳的掩护墙时，补充绕掩护外肩切出的真实几何切线方向，参与同一套 EPV 物理竞价
        if let Some(sxy) = ctx.nearby_screener_xy {
            let sx = sxy[0] - ctx.my_xy[0];
            let sy = sxy[1] - ctx.my_xy[1];
            let sd = libm::hypot(sx, sy);
            let min_scr_sep = my_half_w + nearby_scr_half_w;
            if sd > min_scr_sep * 0.85 {
                let sux = sx / sd;
                let suy = sy / sd;
                let px = -suy;
                let py = sux;
                let rub_offset = super::super::chain_physics::shoulder_rub_offset_m(
                    my_half_w,
                    nearby_scr_half_w,
                );
                // 纯几何擦肩切线：直接瞄准掩护人外肩切点 S + p * side_sgn * rub_offset，
                // 避免朝篮筐偏置过大导致持球人撞穿掩护人躯干把掩护人撞飞失衡
                let tangent_off = rub_offset * 1.15;
                for side_sgn in [-1.0_f64, 1.0_f64] {
                    let tx = sx + px * side_sgn * tangent_off;
                    let ty = sy + py * side_sgn * tangent_off;
                    let tl = libm::hypot(tx, ty);
                    if tl > 1e-4 && ray_count < 7 {
                        ray_dirs[ray_count] = (tx / tl, ty / tl);
                        ray_count += 1;
                    }
                }
            }
        }
        let off_lineup = &self.state.team_states[ctx.off_idx].active_lineup_slots;
        let def_lineup = &self.state.team_states[ctx.def_idx].active_lineup_slots;
        let off_players = &self.teams[ctx.off_idx].players;
        let def_players = &self.teams[ctx.def_idx].players;
        let base_drive_state = build_tactical_state_view(
            belief,
            ctx.off_idx,
            ctx.def_idx,
            true,
            ctx.slot % 5,
            ctx.rim_xy,
            ctx.attack_dir,
            ctx.sc_ds,
        );
        let mut def_collapse_speeds = [self.tunables.physics.max_offball_speed_min_max_m_s[0]; 5];
        for d_pos in 0..5 {
            let dr = def_lineup[d_pos];
            if dr != ROSTER_IDX_NONE && usize::from(dr) < def_players.len() {
                let ds = &def_players[usize::from(dr)];
                def_collapse_speeds[d_pos] =
                    crate::engine::l1_physics::kinematics::defender_closeout_speed_mps(
                        &self.tunables,
                        ds,
                    );
            }
        }
        let step_bs_desired_y_sign = if ctx.my_xy[1].abs() > my_half_w {
            match self
                .active_step_ball_screen(ctx.off_idx)
                .map(|(_, _, side, _, _, _)| side)
            {
                Some(crate::tactical_ir::ScreenDirection::TowardMiddle) => -ctx.my_xy[1].signum(),
                Some(crate::tactical_ir::ScreenDirection::TowardBaseline) => ctx.my_xy[1].signum(),
                _ => 0.0,
            }
        } else {
            0.0
        };
        let mut best_ray: Option<([f64; 2], f32, f32, bool, u8, u8, f32)> = None;

        for &(rx, ry) in &ray_dirs[..ray_count] {
            let (mut cand_tx, mut cand_ty) = ctx.nav_bounds.clamp(
                ctx.my_xy[0] + rx * drive_step,
                ctx.my_xy[1] + ry * drive_step,
            );

            // 突破射线队友通道检查（真实篮球原则：掩护人允许贴肩绕过，但绝不朝非掩护队友怀里硬冲带入协防）
            let mut mate_lane_pen = 0.0_f32;
            for t_pos in 0..5 {
                let t_slot = ctx.off_idx * 5 + t_pos;
                if t_slot == ctx.slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                let is_active_screener = belief.actors[t_slot].action_cue
                    == PlayerActionState::SetScreen as u8
                    || ctx
                        .nearby_screener_xy
                        .is_some_and(|sxy| libm::hypot(txy[0] - sxy[0], txy[1] - sxy[1]) < 0.75);
                if is_active_screener {
                    continue;
                }
                let vx = txy[0] - ctx.my_xy[0];
                let vy = txy[1] - ctx.my_xy[1];
                let proj = vx * rx + vy * ry;
                if proj > 0.25 && proj < drive_step + 0.8 {
                    let perp = libm::fabs(vx * ry - vy * rx);
                    if perp < 2.25 {
                        mate_lane_pen =
                            mate_lane_pen.max(((2.25 - perp) as f32 * 0.30).min(0.60));
                    }
                }
                let d_t = libm::hypot(cand_tx - txy[0], cand_ty - txy[1]);
                if d_t < 2.25 && d_t > 0.05 {
                    mate_lane_pen = mate_lane_pen.max(((2.25 - d_t) as f32 * 0.28).min(0.55));
                    let push = (2.25 - d_t) * 0.65;
                    (cand_tx, cand_ty) = ctx.nav_bounds.clamp(
                        cand_tx + ((cand_tx - txy[0]) / d_t) * push,
                        cand_ty + ((cand_ty - txy[1]) / d_t) * push,
                    );
                }
            }

            let eff_dx = cand_tx - ctx.my_xy[0];
            let eff_dy = cand_ty - ctx.my_xy[1];
            let actual_step = libm::hypot(eff_dx, eff_dy);
            if actual_step < 0.75 {
                continue;
            }
            let eff_ux = eff_dx / actual_step;
            let eff_uy = eff_dy / actual_step;

            // 左右手物理约束：沿该射线突破将自然使用外侧手护球，弱手突破受控球属性对应的 L1 速度与失误约束
            let ray_right = eff_ux * uy - eff_uy * ux;
            let ray_hand = if ray_right >= 0.12 {
                1i8
            } else if ray_right <= -0.12 {
                -1i8
            } else {
                crate::engine::l1_physics::kinematics::dominant_dribble_hand(
                    snap.physical.dominant_hand,
                )
            };
            let ray_off_hand = crate::engine::l1_physics::kinematics::is_off_hand_dribble(
                snap.physical.dominant_hand,
                ray_hand,
            );
            let ray_drive_speed = drive_speed_mps
                * crate::engine::l1_physics::kinematics::off_hand_drive_speed_factor(
                    snap.attributes[AttrIdx::BallHandle],
                    ray_off_hand,
                );
            // 真实动力学到达时间（含当前速度惯性与变向制动代价）
            let dt_kin = kinematic_arrival_time_s(
                ctx.my_xy,
                my_vel,
                [cand_tx, cand_ty],
                ray_drive_speed,
                my_max_acc,
            );
            let dt_drive = dt_kin.clamp(0.25, 1.15);
            if ctx.sc_ds < (dt_drive * 10.0) as u16 + 2 {
                continue;
            }
            let sc_after_ds = ctx.sc_ds.saturating_sub((dt_drive * 10.0) as u16);

            // 检查该射线是否真正贴肩经过己方掩护墙（基于真实双人肩宽偏置，绝不把远离掩护墙的拒绝射线误判为借掩护）
            let rub_band_m = super::super::chain_physics::shoulder_rub_offset_m(
                my_half_w,
                nearby_scr_half_w,
            ) + my_half_w + nearby_scr_half_w;
            let ray_uses_screen = ctx.nearby_screener_xy.is_some_and(|sxy| {
                let sx = sxy[0] - ctx.my_xy[0];
                let sy = sxy[1] - ctx.my_xy[1];
                let s_proj = sx * eff_ux + sy * eff_uy;
                let s_perp = libm::fabs(sx * eff_uy - sy * eff_ux);
                s_proj > my_half_w * 0.5
                    && s_proj < actual_step + nearby_scr_half_w * 2.0
                    && s_perp <= rub_band_m
            });

            // 沿该射线走廊扫描真实刚体阻挡者与真正被掩护墙阻隔追防路线的防守人（纯方向几何 screen_detour_m，
            // 移除方向无关的近距豁免，确保只有真正把追防人挂在掩护墙上的擦肩射线才能获得掩护分离红利）
            let mut ray_blockers = 0u8;
            let mut near_blockers = 0u8;
            let mut ray_hung_defs = 0u8;
            let mut min_blk_proj = actual_step;
            for d_pos in 0..5 {
                let d_slot = ctx.def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[d_pos];
                let def_half_w = if dr != ROSTER_IDX_NONE {
                    self.teams[ctx.def_idx].players[usize::from(dr) % 15]
                        .physical
                        .shoulder_half_width_m()
                } else {
                    super::super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M
                };
                let pair_body_span = my_half_w + def_half_w;
                let scr_def_span = nearby_scr_half_w + def_half_w;
                let hung_on_screen = ray_uses_screen
                    && ctx.nearby_screener_xy.is_some_and(|sxy| {
                        crate::engine::l3_cognition::affordance::shared::screen_detour_m(
                            ds.pos_xy,
                            [cand_tx, cand_ty],
                            sxy,
                            scr_def_span,
                        ) > 0.0
                    });
                if hung_on_screen {
                    ray_hung_defs = ray_hung_defs.saturating_add(1);
                }
                let vx = ds.pos_xy[0] - ctx.my_xy[0];
                let vy = ds.pos_xy[1] - ctx.my_xy[1];
                let proj = vx * eff_ux + vy * eff_uy;
                if proj > my_half_w && proj < actual_step + pair_body_span {
                    let perp = libm::fabs(vx * eff_uy - vy * eff_ux);
                    let spd = libm::hypot(ds.vel_xy[0], ds.vel_xy[1]);
                    // 运动学绕过身位判定：斜向突破到达防守人纵深平面时间 t_off 与防守人反应+滑步截断时间 t_def_cut 对比
                    let beat_hip_kinematically =
                        if perp > pair_body_span && drive_speed_mps > super::shared::MIN_KINEMATIC_SPEED_MPS {
                            let (def_lat_mps, def_max_acc) = if dr != ROSTER_IDX_NONE {
                                let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                                let base_close =
                                    crate::engine::l1_physics::kinematics::defender_closeout_speed_mps(
                                        &self.tunables,
                                        d_snap,
                                    );
                                let lat_ratio = 0.55
                                    + 0.30
                                        * (f64::from(d_snap.attributes[AttrIdx::LateralAgility]) / 99.0);
                                let d_acc = crate::world_physics::ground_accel_mps2(
                                    d_snap.attributes[AttrIdx::LateralAgility],
                                    d_snap.physical.weight_kg,
                                );
                                ((base_close * lat_ratio).max(super::shared::MIN_KINEMATIC_SPEED_MPS), d_acc)
                            } else {
                                (drive_speed_mps * 0.70, my_max_acc * 0.85)
                            };
                            let intercept_xy = [ctx.my_xy[0] + eff_ux * proj, ctx.my_xy[1] + eff_uy * proj];
                            let cut_ratio = (perp - pair_body_span) / perp;
                            let def_cut_xy = [
                                ds.pos_xy[0] + (intercept_xy[0] - ds.pos_xy[0]) * cut_ratio,
                                ds.pos_xy[1] + (intercept_xy[1] - ds.pos_xy[1]) * cut_ratio,
                            ];
                            let t_off = kinematic_arrival_time_s(
                                ctx.my_xy,
                                my_vel,
                                intercept_xy,
                                ray_drive_speed,
                                my_max_acc,
                            );
                            let t_def_cut = super::shared::DEF_REACTION_LATENCY_S
                                + kinematic_arrival_time_s(
                                    ds.pos_xy,
                                    ds.vel_xy,
                                    def_cut_xy,
                                    def_lat_mps,
                                    def_max_acc,
                                );
                            t_off < t_def_cut
                        } else {
                            false
                        };
                    let corridor_half_w = pair_body_span * 1.8;
                    if !hung_on_screen
                        && !beat_hip_kinematically
                        && perp < corridor_half_w
                        && !(proj < handler_drive_step_reach
                            && spd > drive_speed_mps * 0.35
                            && ctx.closeout_blowby > 0.25)
                    {
                        ray_blockers += 1;
                        if proj < handler_drive_step_reach {
                            near_blockers += 1;
                        }
                        if proj < min_blk_proj {
                            min_blk_proj = proj;
                        }
                    }
                }
            }

            // 刚体物理阻挡约束：若射线走廊存在未挂掩护的正面阻挡者，预测到达点截断在阻挡者前 0.85m
            let ray_screen_active = (ray_uses_screen && ray_hung_defs > 0) || pnr_read_active;
            let (proj_end_x, proj_end_y) =
                if !ray_screen_active && ctx.closeout_blowby < 0.25 && ray_blockers >= 1 {
                    let stop_dist = (min_blk_proj - 0.85).max(0.0);
                    ctx.nav_bounds.clamp(
                        ctx.my_xy[0] + eff_ux * stop_dist,
                        ctx.my_xy[1] + eff_uy * stop_dist,
                    )
                } else {
                    (cand_tx, cand_ty)
                };

            let finish_eval = eval_belief_shot_epv(
                &self.geom,
                &self.tunables,
                &self.badges,
                self.shot_kinematics.as_ref(),
                belief,
                &self.state.team_states[ctx.def_idx].active_lineup_slots,
                &self.teams[ctx.def_idx].players,
                ctx.def_idx,
                snap,
                [proj_end_x, proj_end_y],
                [
                    eff_ux * ray_drive_speed * 0.55,
                    eff_uy * ray_drive_speed * 0.55,
                ],
                libm::atan2(ctx.rim_xy.1 - cand_ty, ctx.rim_xy.0 - cand_tx),
                ctx.attack_dir,
                false,
                false,
                dt_drive,
                fatigue_penalty,
                rhythm_score,
                0.0,
                false,
            );
            let p_miss = (1.0
                - finish_eval.p_clean_make
                - finish_eval.p_and1
                - finish_eval.p_foul_miss
                - finish_eval.p_blk_tov)
                .clamp(0.0, 1.0);
            let oreb_ev = p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * 0.55;

            let eff_close_defs = if near_blockers == 0 {
                0
            } else {
                ctx.corridor.close_def_count.saturating_sub(ray_hung_defs)
            };
            let off_hand_tov_pen = if ray_off_hand {
                (1.0 - ctx.handle_attr) * 0.055
            } else {
                0.0
            };
            // 第一性原理协防 help_eta 与禁区拥挤度扫描（严格 180° 对称）：
            // 计算所有非主防/非挂掩护协防人到达突破落点与篮下路径的物理 help_eta，
            // 纳入禁区拥挤度干扰降权及撞墙失误/进攻犯规风险。
            let dist_rim_end = self.geom.dist_to_rim(proj_end_x, proj_end_y, ctx.attack_dir);
            let mid_rim_x = 0.5 * (proj_end_x + ctx.rim_xy.0);
            let mid_rim_y = 0.5 * (proj_end_y + ctx.rim_xy.1);
            let mut help_arrival_pressure = 0.0_f32;
            let mut paint_crowd_defs = 0u8;
            for d_pos in 0..5 {
                let d_slot = ctx.def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let coast_x = ds.pos_xy[0] + ds.vel_xy[0] * dt_drive.min(0.22);
                let coast_y = ds.pos_xy[1] + ds.vel_xy[1] * dt_drive.min(0.22);
                let d_to_rim = self.geom.dist_to_rim(coast_x, coast_y, ctx.attack_dir);
                if d_to_rim <= 3.6 {
                    paint_crowd_defs = paint_crowd_defs.saturating_add(1);
                }
                if d_slot as u8 == ctx.corridor.nearest_def_slot {
                    continue;
                }
                let detour = if ray_uses_screen {
                    ctx.nearby_screener_xy.map_or(0.0, |sxy| {
                        crate::engine::l3_cognition::affordance::shared::screen_detour_m(
                            [coast_x, coast_y],
                            [proj_end_x, proj_end_y],
                            sxy,
                            nearby_scr_half_w + super::super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M,
                        )
                    })
                } else {
                    0.0
                };
                let d_to_end = libm::hypot(proj_end_x - coast_x, proj_end_y - coast_y);
                let d_to_mid = libm::hypot(mid_rim_x - coast_x, mid_rim_y - coast_y);
                let help_dist = (if dist_rim_end <= 4.0 {
                    d_to_end.min(d_to_mid)
                } else {
                    d_to_end
                }) + detour;
                let help_spd = def_collapse_speeds[d_pos].max(super::shared::MIN_KINEMATIC_SPEED_MPS);
                let help_eta = super::shared::DEF_REACTION_LATENCY_S + (help_dist - 0.85).max(0.0) / help_spd;
                if help_eta <= dt_drive + 0.35 {
                    let p = ((dt_drive + 0.35 - help_eta) / 0.85).clamp(0.0, 1.0) as f32;
                    help_arrival_pressure += p;
                }
            }
            // 协防合围与禁区撞墙风险随突破进入油漆区/篮下深度连续增强（5.2m 外弧顶绕掩护不误判为禁区撞墙）
            let paint_depth_w = ((5.2 - dist_rim_end) / 2.2).clamp(0.0, 1.0) as f32;
            let help_arrival_pressure = (help_arrival_pressure * paint_depth_w).min(2.2);
            let wall_charge_tov = (help_arrival_pressure * 0.055
                + f32::from(paint_crowd_defs.saturating_sub(1)) * 0.040 * paint_depth_w)
                .min(0.20);
            let p_tov = (0.045
                + (1.0 - ctx.handle_attr) * 0.075
                + off_hand_tov_pen
                + f32::from(near_blockers) * 0.065
                + f32::from(eff_close_defs.saturating_sub(1)) * 0.12
                + wall_charge_tov)
                .clamp(0.04, 0.52);

            // Bellman 最优性：突破到达 proj_end 后并非被迫在 5m 处急停强投，而是拥有 max(直接终结, 活球延续优势) 期权。
            // 篮下/油漆区终结按协防到达压力与禁区拥挤度平滑降权，杜绝顶着协防墙盲目强上。
            let rim_crowd_damp = if dist_rim_end <= 3.8 {
                1.0_f32
                    / (1.0_f32
                        + help_arrival_pressure * 0.54
                        + f32::from(paint_crowd_defs.saturating_sub(1)) * 0.28)
            } else {
                1.0_f32
            };
            let v_finish = ((finish_eval.epv_pts + oreb_ev).max(0.0)) * rim_crowd_damp;
            let rim_progress = ((ctx.dist_rim - dist_rim_end) / 4.0).clamp(0.0, 1.0) as f32;
            let openness_end = ((finish_eval.min_def_d - 0.65) / 1.55).clamp(0.0, 1.0);
            let sit_reset_end = situation_reset_value(
                sc_after_ds,
                ctx.adv.situation,
                self.coach_intents[ctx.off_idx].pace_bias,
                if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
            );
            // 5v5 零和突分前瞻（Drive & Kick EPV）：
            // 将持球人推演至 proj_end，同时按物理反应延迟与最大速度推演近端协防收缩，
            // 用共享零和状态价值函数 eval_offensive_state_epv 计算真实突分传球期权 v_kick（0-alloc、无魔数跳变）
            let mut post_drive_state = base_drive_state;
            let h_pos = ctx.slot % 5;
            post_drive_state.off_xy[h_pos] = [proj_end_x, proj_end_y];
            post_drive_state.off_vel[h_pos] = [
                eff_ux * ray_drive_speed * 0.55,
                eff_uy * ray_drive_speed * 0.55,
            ];
            post_drive_state.handler_gathered = false;
            post_drive_state.handler_driving = false;
            post_drive_state.sc_ds = sc_after_ds;
            let coast_dt = dt_drive.min(0.22);
            let collapse_dt = (dt_drive - 0.22).max(0.0);
            for d_pos in 0..5 {
                if !post_drive_state.def_active[d_pos] {
                    continue;
                }
                let dxy = post_drive_state.def_xy[d_pos];
                let dvel = post_drive_state.def_vel[d_pos];
                let cx = dxy[0] + dvel[0] * coast_dt;
                let cy = dxy[1] + dvel[1] * coast_dt;
                let fx = proj_end_x - cx;
                let fy = proj_end_y - cy;
                let df = libm::hypot(fx, fy);
                if collapse_dt > 0.0 && df > 0.75 && df < 5.6 {
                    // 反应延迟惯性滑行后，近端协防人随突破深度连续向落点收缩，自然拉空其原对位外线射手供突分评估
                    let collapse_w = ((5.6 - df) / 4.4).clamp(0.15, 0.80);
                    let step =
                        (def_collapse_speeds[d_pos] * collapse_dt * collapse_w).min(df - 0.75);
                    post_drive_state.def_xy[d_pos] =
                        [cx + (fx / df) * step, cy + (fy / df) * step];
                } else {
                    post_drive_state.def_xy[d_pos] = [cx, cy];
                }
            }
            let post_drive_eval = eval_offensive_state_epv(
                &self.geom,
                &post_drive_state,
                off_lineup,
                off_players,
                def_lineup,
                def_players,
            );
            // 单分支真实突分 EPV（无 LogSumExp 多分支叠加通胀，与 Shoot / Pass / Hold 严格同货币）
            let v_kick = if sc_after_ds >= 15 {
                post_drive_eval.v_pass_best as f32
            } else {
                0.0
            };

            // 进攻三秒规则约束：已在三秒区停留 >= 1.5s 时，不可继续在禁区内“运球延续”（v_continue_floor=0），只能终结或突分出球
            let stays_in_paint_3s = p_self.paint_timer_ds >= 15
                && self.geom.is_in_paint(proj_end_x, proj_end_y, ctx.attack_dir, 0.0);
            let iso_1v1_bonus = if !ray_uses_screen
                && ctx.nearby_screener_xy.is_none()
                && near_blockers <= 1
                && help_arrival_pressure < 0.65
                && ctx.corridor.nearest_def_slot != 0xFF
            {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                    [usize::from(ctx.corridor.nearest_def_slot) % 5];
                if dr != ROSTER_IDX_NONE {
                    let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                    let iso_adv = super::shared::eval_iso_matchup_advantage(snap, d_snap);
                    let late_w = ((70.0 - f32::from(ctx.sc_ds)) / 50.0).clamp(0.0, 1.0);
                    let takeover = ((iso_adv - 0.08).max(0.0) * 1.35
                        + late_w * (iso_adv + 0.18).max(0.0) * 0.85)
                        .clamp(0.0, 1.0);
                    takeover * 0.34
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let v_continue_floor = if stays_in_paint_3s || sc_after_ds < 25 {
                0.0
            } else {
                // 平滑连续活球延续底价（双曲线平滑衰减，零阶跃魔数；开阔下坡与挂住追防平滑提升延续期权）
                let lane_clear_w = 1.0_f32 / (1.0_f32 + f32::from(near_blockers) * 1.15);
                let screen_bonus = if ray_uses_screen {
                    (f32::from(ray_hung_defs) * 0.10).min(0.14)
                } else {
                    0.0_f32
                };
                let help_cont_damp = 1.0_f32 / (1.0_f32 + help_arrival_pressure * 0.15);
                let base_cont = if ray_screen_active { 0.92_f32 } else { 0.74_f32 };
                sit_reset_end
                    * (base_cont
                        + 0.22 * lane_clear_w * openness_end * (0.30 + 0.70 * rim_progress)
                        + screen_bonus
                        + iso_1v1_bonus)
                    * help_cont_damp
            };
            // Bellman 最优值：落点处拥有 max(直接终结, 真实突分传球 v_kick, 活球延续) 期权 + Bonus 造犯规期望罚球
            let v_state = v_finish.max(v_kick).max(v_continue_floor) + bonus_ft_ev;
            // 动力学变向/制动额外耗时代价：仅惩罚偏离当前速度惯性的折返启动，不对直线推进距离征税
            let dt_straight = actual_step / ray_drive_speed.max(1.0);
            let kin_time_pen = ((dt_kin - dt_straight).max(0.0) as f32) * 0.14;
            let early_unscreened_pen = if !ctx.my_in_backcourt
                && !ray_screen_active
                && ctx.closeout_blowby < 0.25
                && ctx.sc_ds > 70
                && ctx.adv.def_set_index > 0.35
                && ctx.corridor.nearest_def_d < 2.65
                && iso_1v1_bonus < 0.07
            {
                let cw = ((f32::from(ctx.sc_ds) - 70.0) / 85.0).clamp(0.0, 1.0);
                cw * ctx.adv.def_set_index * 0.68
            } else {
                0.0
            };
            let owner_hold_s_dr =
                (ctx.pass_age.min(u32::from(self.state.possession_tick)) as f32) * 0.1;
            let my_spd_dr = libm::hypot(p_self.vx_m_s, p_self.vy_m_s);
            let pinned_drive_pen = if !ctx.my_in_backcourt
                && owner_hold_s_dr > 1.10
                && my_spd_dr < 0.85
                && ctx.corridor.nearest_def_d < 1.30
            {
                ((owner_hold_s_dr - 1.10) * 0.90).min(0.85)
            } else {
                0.0
            };
            let ray_net_ev = ((1.0 - p_tov) * v_state
                - kin_time_pen
                - mate_lane_pen
                - early_unscreened_pen
                - pinned_drive_pen)
                .max(0.0);
            let ray_dir_align = if ray_uses_screen && step_bs_desired_y_sign != 0.0 {
                (eff_uy * step_bs_desired_y_sign).clamp(0.0, 1.0) as f32
            } else {
                0.0_f32
            };
            // 仅用极轻战术方向偏置作为等价 EPV 射线的顺向决胜项，不污染纯物理 expected_value；
            // 若防守冰封/超前封锁战术侧，纯 EPV 差值自然压过该偏置并涌现拒绝掩护（Reject）
            let ray_select_score = ray_net_ev + ray_dir_align * 0.04;

            if best_ray.is_none_or(|b| ray_select_score > b.2) {
                best_ray = Some((
                    [cand_tx, cand_ty],
                    ray_net_ev,
                    ray_select_score,
                    ray_screen_active,
                    ray_hung_defs,
                    near_blockers,
                    ray_dir_align,
                ));
            }
        }

        let Some((
            best_xy,
            drive_net_ev,
            _best_select_score,
            screen_active_for_drive,
            hung_defs_for_drive,
            blockers_for_drive,
            dir_align_for_drive,
        )) = best_ray
        else {
            return;
        };

        // M61/M66.1 进攻端挡拆 Read & React（纯 WorldBelief）：仅在突破走廊前方存在真实阻挡且形成双人夹击时惩罚硬突；
        // 若突破射线前方无正面对位阻挡（blockers_for_drive == 0，如已绕过掩护或一步过人），身后的追防人并不构成夹击陷阱
        let true_blitz_trap = blockers_for_drive >= 1
            && ctx.corridor.close_def_count.saturating_sub(hung_defs_for_drive) >= 2;
        let blitz_trap_pen = if true_blitz_trap { 0.22_f32 } else { 0.0_f32 };
        let iso_drive_mode = !ctx.my_in_backcourt
            && !screen_active_for_drive
            && ctx.nearby_screener_xy.is_none()
            && ctx.corridor.nearest_def_slot != 0xFF
            && {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                    [usize::from(ctx.corridor.nearest_def_slot) % 5];
                dr != ROSTER_IDX_NONE && {
                    let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                    let iso_adv = super::shared::eval_iso_matchup_advantage(snap, d_snap);
                    let late_w = ((75.0 - f32::from(ctx.sc_ds)) / 50.0).clamp(0.0, 1.0);
                    ((iso_adv - 0.08).max(0.0) * 1.45 + late_w * (iso_adv + 0.18).max(0.0) * 0.90)
                        > 0.28
                }
            };
        let drive_commit = if screen_active_for_drive {
            9
        } else if iso_drive_mode {
            11
        } else {
            7
        };
        let drive_screen_align = if screen_active_for_drive && ctx.nearby_screener_xy.is_some() {
            0.14_f32 + dir_align_for_drive * 0.06
        } else {
            0.0_f32
        };
        out.push(Affordance {
            kind: IntentKind::Drive,
            target_slot: ctx.corridor.nearest_def_slot,
            target_xy: best_xy,
            expected_value: drive_net_ev,
            spacing_value: 0.0,
            coach_alignment: drive_screen_align,
            risk_cost: blitz_trap_pen,
            commit_ticks: drive_commit,
            // 突破途中防守人让出通道（DEFENDER_OPENED_LANE）是利好而非中止理由，不应因此打断正在进行的突破
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::ARRIVED_TARGET,
        });
    }

    fn push_on_ball_passes(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 3. Pass（第一性原理单货币物理前向推演）：
        //    约束层（L2 物理 SSOT）：
        //      P_complete(j) = (1 - P_steal) * (1 - P_catch_loss)
        //      其中 P_steal 来自 L2 eval_pass_interception_prob，
        //      P_catch_loss 来自 L2 catch_loss_probability(3D 到达速度) + long_pass_catch_loss_extra + screen_bracing_catch_loss。
        //    决策层（4 项同量纲 EPV 延续价值，零战术魔数加权与跳变阈值）：
        //      V(Pass_j) = P_complete(j) * max(V_shoot(j), V_drive(j), V_swing(j), V_create(j)) - staleness_pen
        //    接球出手、顺下/攻击扑防突破、4打3二传中转与阵地重置全部由物理时空与能力自然涌现。
        #[derive(Clone, Copy)]
        struct PassCandidateEval {
            slot: u8,
            roster_idx: usize,
            lead_xy: [f64; 2],
            vel_xy: [f64; 2],
            recv_speed: f64,
            dt_flight: f64,
            sc_after_ds: u16,
            target_def_at_catch: f64,
            t_in_backcourt: bool,
            target_bracing_screen: bool,
            p_complete: f32,
            t_pass_skill: f64,
            v_shoot: f32,
            v_drive: f32,
            v_create: f32,
            staleness_pen: f32,
            is_tactical_dho_pair: bool,
            is_dho_handoff: bool,
        }

        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];

        let pass_speed_mps = crate::engine::l2_rules::pass_flight::estimate_pass_speed_mps(
            snap.attributes[AttrIdx::PassAccuracy],
            snap.attributes[AttrIdx::Strength],
        );
        let pass_skill = (0.65 * f64::from(snap.attributes[AttrIdx::PassAccuracy])
            + 0.35 * f64::from(snap.attributes[AttrIdx::Strength]))
            / 99.0;
        let safe_catch_bounds = self.geom.inbounds_nav_bounds_xy(0.55, 0.35);
        let pass_three_max = (self.geom.three_arc_radius_m + 1.8).max(8.8);
        let used_screen_recently = self.state.play_screen_contact_ds[ctx.off_idx] > 0
            || self.state.screen_ready_ticks[ctx.off_idx] > 0
            || self.screen_used_this_tick;
        let tactical_ctx =
            self.tactical_context(ctx.off_idx, self.active_offensive_situation(ctx.off_idx));
        let active_step = self.active_action_step(ctx.off_idx);
        let my_bound_role = tactical_ctx.map(|tc| tc.role_bindings[ctx.slot % 5]);

        // 第一遍：在栈上评估所有合法接球人的物理完成率与单步延续价值（V_shoot / V_drive / V_create）
        let mut cands: [Option<PassCandidateEval>; 5] = [None; 5];

        for (t_pos, cand_slot) in cands.iter_mut().enumerate() {
            let t_slot = ctx.off_idx * 5 + t_pos;
            if t_slot == ctx.slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let tr = self.state.team_states[ctx.off_idx].active_lineup_slots[t_pos];
            if tr == ROSTER_IDX_NONE {
                continue;
            }
            let t_roster_idx = usize::from(tr) % 15;
            let t_snap = &self.teams[ctx.off_idx].players[t_roster_idx];

            let raw_lead = pass_lead_factor(ts.pos_xy, ts.vel_xy, ctx.rim_xy, ts.signal_cue);
            let raw_pass_dist =
                libm::hypot(ts.pos_xy[0] - ctx.my_xy[0], ts.pos_xy[1] - ctx.my_xy[1]);
            let is_tactical_dho_pair = self.is_active_dho_pair(ctx.off_idx, ctx.slot, t_slot);
            let recv_bracing_screen = ts.action_cue == PlayerActionState::SetScreen as u8;
            let is_dho_est = super::super::chain_physics::is_dho_handoff_geometry(
                ctx.my_xy,
                ts.pos_xy,
                snap.physical.wingspan_cm,
                t_snap.physical.wingspan_cm,
                is_tactical_dho_pair,
                used_screen_recently,
                recv_bracing_screen,
            );
            let dist_decay =
                crate::engine::l2_rules::pass_flight::pass_lead_dist_decay(raw_pass_dist);
            let lead_factor = raw_lead * dist_decay;
            let eff_speed = (pass_speed_mps
                * crate::physics::pass::long_pass_drag_factor(raw_pass_dist))
            .max(9.5);
            let Some(mut lead_xy) = (if is_dho_est {
                let raw_t =
                    super::super::chain_physics::handoff_transfer_target_xy(ts.pos_xy, ts.vel_xy);
                let (cx, cy) = safe_catch_bounds.clamp(raw_t[0], raw_t[1]);
                Some([cx, cy])
            } else {
                feasibility::solve_intercept_xy(
                    &self.geom,
                    ctx.my_xy,
                    ts.pos_xy,
                    ts.vel_xy,
                    eff_speed,
                    lead_factor,
                )
            }) else {
                continue;
            };

            if self.geom.is_out_of_bounds(ts.pos_xy[0], ts.pos_xy[1])
                || safe_catch_bounds.violation(lead_xy[0], lead_xy[1]) > 0.0
            {
                continue;
            }
            if self.state.ball_in_frontcourt
                && (ts.pos_xy[0] * ctx.attack_dir <= 0.35 || lead_xy[0] * ctx.attack_dir <= 0.35)
            {
                // 规则约束：已建立前场球权后严禁向后场回传（回场违例 EPV = 0）
                continue;
            }
            let mut pass_dist = libm::hypot(lead_xy[0] - ctx.my_xy[0], lead_xy[1] - ctx.my_xy[1]);
            let min_pass_dist = if is_dho_est { 0.30 } else { 1.15 };
            if !(min_pass_dist..=18.5).contains(&pass_dist) {
                continue;
            }

            let mut t_dist_rim = libm::hypot(ctx.rim_xy.0 - lead_xy[0], ctx.rim_xy.1 - lead_xy[1]);
            let est_direct_dt = if is_dho_est {
                0.10
            } else {
                (pass_dist / eff_speed).clamp(0.18, 1.15)
            };
            let (raw_lane_def, direct_def_at_catch) = scan_pass_lane(
                belief,
                ctx.def_idx,
                ctx.my_xy,
                lead_xy,
                pass_dist,
                est_direct_dt,
            );
            let mut lane_risk_est = if is_dho_est {
                // 贴身手递手由持球人躯干护球屏蔽，仅当防守人实质挤入中缝（< 0.65m）才产生交接风险
                ((0.65 - raw_lane_def) / 0.65).clamp(0.0, 1.0)
            } else {
                ((1.85 - raw_lane_def) / 1.85).clamp(0.0, 1.0)
            };
            let is_outlet_est = ctx.dist_rim > self.geom.half_length_m && pass_dist >= 9.0;
            let mut est_pass_kind_u8 = crate::engine::select_pass_kind(
                is_dho_est,
                false,
                lane_risk_est,
                if is_dho_est { raw_pass_dist } else { pass_dist },
                t_dist_rim,
                is_outlet_est,
                ctx.dist_rim,
            );
            let mut dt_flight = if est_pass_kind_u8 == crate::physics::pass::HANDOFF {
                0.10
            } else {
                crate::physics::pass::dynamic_duration_s(
                    est_pass_kind_u8,
                    [ctx.my_xy[0], ctx.my_xy[1], 1.35],
                    [lead_xy[0], lead_xy[1], 1.30],
                    pass_skill,
                    lane_risk_est,
                    f64::from(ctx.adv.clock_urgency),
                    self.tunables.physics.pass_speed_min_max,
                )
            };
            // 与 motor.rs 单一真源对齐：非直传（Lob/Bounce/Outlet）按真实飞行速度重算提前量、车道风险与球路类型；
            // 贴身手递手（HANDOFF）保持 1 拍零大提前量交接，绝不向外空地抛传。
            let mut refined = false;
            if est_pass_kind_u8 != crate::physics::pass::CHEST
                && est_pass_kind_u8 != crate::physics::pass::HANDOFF
            {
                let actual_speed = (pass_dist / dt_flight.max(0.08)).max(6.0);
                if let Some(refined_xy) = feasibility::solve_intercept_xy(
                    &self.geom,
                    ctx.my_xy,
                    ts.pos_xy,
                    ts.vel_xy,
                    actual_speed,
                    lead_factor,
                ) {
                    if safe_catch_bounds.violation(refined_xy[0], refined_xy[1]) <= 0.0
                        && !(self.state.ball_in_frontcourt
                            && refined_xy[0] * ctx.attack_dir <= 0.35)
                    {
                        let refined_dist =
                            libm::hypot(refined_xy[0] - ctx.my_xy[0], refined_xy[1] - ctx.my_xy[1]);
                        if (1.15..=18.5).contains(&refined_dist) {
                            lead_xy = refined_xy;
                            pass_dist = refined_dist;
                            t_dist_rim =
                                libm::hypot(ctx.rim_xy.0 - lead_xy[0], ctx.rim_xy.1 - lead_xy[1]);
                            let (refined_lane_def, _) = scan_pass_lane(
                                belief,
                                ctx.def_idx,
                                ctx.my_xy,
                                lead_xy,
                                pass_dist,
                                dt_flight,
                            );
                            lane_risk_est = ((1.85 - refined_lane_def) / 1.85).clamp(0.0, 1.0);
                            est_pass_kind_u8 = crate::engine::select_pass_kind(
                                used_screen_recently && pass_dist <= 2.4,
                                false,
                                lane_risk_est,
                                pass_dist,
                                t_dist_rim,
                                ctx.dist_rim > self.geom.half_length_m && pass_dist >= 9.0,
                                ctx.dist_rim,
                            );
                            dt_flight = crate::physics::pass::dynamic_duration_s(
                                est_pass_kind_u8,
                                [ctx.my_xy[0], ctx.my_xy[1], 1.35],
                                [lead_xy[0], lead_xy[1], 1.30],
                                pass_skill,
                                lane_risk_est,
                                f64::from(ctx.adv.clock_urgency),
                                self.tunables.physics.pass_speed_min_max,
                            );
                            refined = true;
                        }
                    }
                }
            }
            let is_lob_est = est_pass_kind_u8 == crate::physics::pass::LOB;
            let est_pass_kind = match est_pass_kind_u8 {
                crate::physics::pass::LOB => crate::enums::PassKind::Lob,
                crate::physics::pass::BOUNCE => crate::enums::PassKind::Bounce,
                crate::physics::pass::OUTLET => crate::enums::PassKind::Outlet,
                crate::physics::pass::HANDOFF => crate::enums::PassKind::Handoff,
                _ => crate::enums::PassKind::Chest,
            };
            // 按真实 dt_flight 与 lead_xy 计算球到达瞬间的防守分离度
            let target_def_at_catch = if refined || (dt_flight - est_direct_dt).abs() > 0.05 {
                scan_pass_lane(
                    belief,
                    ctx.def_idx,
                    ctx.my_xy,
                    lead_xy,
                    pass_dist,
                    dt_flight,
                )
                .1
            } else {
                direct_def_at_catch
            };
            let flight_ticks_q = (dt_flight * 10.0).round().clamp(2.0, 22.0) as u16;
            let dt_flight_q = f64::from(flight_ticks_q) * 0.1;
            let sc_after_ds = ctx.sc_ds.saturating_sub(flight_ticks_q);

            // 物理时间约束：接球时进攻时间必须足够完成出手
            if sc_after_ds < 5 {
                continue;
            }

            // 约束层：L2 统一传球完成概率 P_complete = (1 - P_steal) * (1 - P_catch_loss)
            let p_steal = crate::engine::l2_rules::pass_flight::eval_pass_interception_prob(
                est_pass_kind,
                snap,
                &self.state.team_states[ctx.def_idx].active_lineup_slots,
                &self.teams[ctx.def_idx].players,
                belief,
                ctx.def_idx,
                ctx.my_xy,
                lead_xy,
                pass_dist,
                dt_flight_q,
                &self.tunables,
            );
            let recv_speed = libm::hypot(ts.vel_xy[0], ts.vel_xy[1]);
            // 与 motor.rs / pass_flight.rs 严格对齐：使用量化后飞行时长计算 3D 到达瞬间合速度
            let arrival_vel = crate::physics::pass::velocity(
                est_pass_kind_u8,
                [ctx.my_xy[0], ctx.my_xy[1], 1.35],
                [lead_xy[0], lead_xy[1], 1.30],
                1.0,
                dt_flight_q,
            );
            let arrival_speed_3d = libm::sqrt(
                arrival_vel[0] * arrival_vel[0]
                    + arrival_vel[1] * arrival_vel[1]
                    + arrival_vel[2] * arrival_vel[2],
            );
            let target_bracing_screen =
                ts.action_cue == crate::enums::PlayerActionState::SetScreen as u8;
            let base_catch_loss = crate::physics::pass::catch_loss_probability(
                t_snap.attributes[AttrIdx::HandsCatch],
                arrival_speed_3d,
                target_def_at_catch,
                false,
            );
            let long_catch_loss = crate::physics::pass::long_pass_catch_loss_extra(
                pass_dist,
                snap.attributes[AttrIdx::PassAccuracy],
                t_snap.attributes[AttrIdx::HandsCatch],
                recv_speed,
                is_lob_est,
            );
            let brace_catch_loss =
                crate::physics::pass::screen_bracing_catch_loss(target_bracing_screen);
            let (_, passer_pressure_loss) =
                crate::physics::pass::passer_pressure_bobble_prob_and_loss(
                    snap.attributes[AttrIdx::PassAccuracy],
                    snap.attributes[AttrIdx::PassVision],
                    t_snap.attributes[AttrIdx::HandsCatch],
                    ctx.corridor.nearest_def_d,
                    ctx.corridor.close_def_count,
                );
            let p_catch_loss = (base_catch_loss
                + long_catch_loss
                + brace_catch_loss
                + passer_pressure_loss)
                .clamp(0.0, 0.85) as f32;
            let p_complete = ((1.0 - p_steal) * (1.0 - p_catch_loss)).clamp(0.0, 1.0);

            // (1) V_shoot(j)：球到达瞬间接球出手的真实 L2 期望得分 + 前场篮板延续价值
            //     与 V_drive / V_swing 对称：正在架设掩护者无法立即接球就投；所有空间/篮板系数连续平滑无阶跃
            let t_in_backcourt = lead_xy[0] * ctx.attack_dir <= 0.5;
            let v_shoot = if t_in_backcourt || target_bracing_screen || t_dist_rim > pass_three_max
            {
                0.0_f32
            } else {
                let open_rhythm_bonus = ((target_def_at_catch - 0.90) / 1.15).clamp(0.0, 1.0) * 0.18;
                let t_eval = eval_belief_shot_epv(
                    &self.geom,
                    &self.tunables,
                    &self.badges,
                    self.shot_kinematics.as_ref(),
                    belief,
                    &self.state.team_states[ctx.def_idx].active_lineup_slots,
                    &self.teams[ctx.def_idx].players,
                    ctx.def_idx,
                    t_snap,
                    lead_xy,
                    ts.vel_xy,
                    libm::atan2(ctx.rim_xy.1 - lead_xy[1], ctx.rim_xy.0 - lead_xy[0]),
                    ctx.attack_dir,
                    true,
                    false,
                    (dt_flight_q + if t_dist_rim <= 2.6 { 0.40 } else { 0.46 }).min(1.25),
                    0.0,
                    0.0,
                    open_rhythm_bonus,
                    false,
                );
                let p_miss = (1.0
                    - t_eval.p_clean_make
                    - t_eval.p_and1
                    - t_eval.p_foul_miss
                    - t_eval.p_blk_tov)
                    .clamp(0.0, 1.0);
                let arc_span = (self.geom.three_arc_radius_m - 2.4).max(1.0);
                let dist_frac = ((t_dist_rim - 2.4) / arc_span).clamp(0.0, 1.0) as f32;
                let t_oreb_scale = 1.0_f32 - 0.38_f32 * dist_frac;
                let rim_blend = ((4.0 - t_dist_rim) / 1.6).clamp(0.0, 1.0) as f32;
                let rim_damp = ((target_def_at_catch as f32 - 0.55) / 1.45).clamp(0.25, 1.0);
                let t_contest_reb_damp = 1.0_f32 - rim_blend * (1.0_f32 - rim_damp);
                t_eval.epv_pts
                    + p_miss
                        * BASE_OREB_RATE
                        * t_oreb_scale
                        * t_contest_reb_damp
                        * clock_reset_value(sc_after_ds)
                        * 0.55
            };

            // (2) V_drive(j)：接球后顺下/攻击扑防直插篮筐的真实走廊期望得分
            //     全时段（dt_flight + drive_dt）外推协防收缩，无阶跃截断，不看角色名
            let v_drive = if !t_in_backcourt
                && !target_bracing_screen
                && t_dist_rim > 1.35
                && t_dist_rim <= 9.0
                && sc_after_ds >= 15
            {
                let ux = (ctx.rim_xy.0 - lead_xy[0]) / t_dist_rim;
                let uy = (ctx.rim_xy.1 - lead_xy[1]) / t_dist_rim;
                let drive_dist = (t_dist_rim - 1.25).max(0.0);
                let t_drive_speed =
                    crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(
                        &self.tunables,
                        t_snap,
                    );
                let drive_dt = (drive_dist / t_drive_speed).clamp(0.25, 1.35);
                let drive_ds = (drive_dt * 10.0).round() as u16;
                if sc_after_ds >= drive_ds + 4 {
                    let dt_r = dt_flight_q.min(0.22);
                    // 计入球飞行 + 突破全时段的协防收缩距离，避免慢速高吊球低估协防轮转
                    let help_shift_m = ((dt_flight_q + drive_dt - 0.22).max(0.0) * 2.2).min(2.6);
                    let mut blockers = 0.0_f64;
                    for d_pos in 0..5 {
                        let d_slot = ctx.def_idx * 5 + d_pos;
                        let ds = &belief.actors[d_slot];
                        if !ds.active {
                            continue;
                        }
                        let dx_p = ds.pos_xy[0] + ds.vel_xy[0] * dt_r - lead_xy[0];
                        let dy_p = ds.pos_xy[1] + ds.vel_xy[1] * dt_r - lead_xy[1];
                        let proj = dx_p * ux + dy_p * uy;
                        let perp = (libm::fabs(dx_p * uy - dy_p * ux) - help_shift_m).max(0.0);
                        if proj > -0.35 && proj < drive_dist + 0.50 {
                            if perp < 0.85 {
                                blockers += 1.0;
                            } else if perp < 1.45 {
                                blockers += ((1.45 - perp) / 0.60) * 0.5;
                            }
                        }
                    }
                    let t_vel_toward_rim = ts.vel_xy[0] * ux + ts.vel_xy[1] * uy;
                    let sep_factor = ((target_def_at_catch - 0.55) / 1.35).clamp(0.0, 1.0);
                    let rim_vel_bonus = (t_vel_toward_rim / 4.5).clamp(0.0, 0.35);
                    let handle_skill = (0.55 * f64::from(t_snap.attributes[AttrIdx::BallHandle])
                        + 0.45 * f64::from(t_snap.attributes[AttrIdx::TopSpeed]))
                        / 99.0;
                    let corridor_open = (1.0 - blockers * 0.42).clamp(0.0, 1.0);
                    let dist_factor =
                        (1.0 - ((drive_dist - 2.0).max(0.0) / 8.0) * 0.35).clamp(0.45, 1.0);
                    let p_reach_rim = ((0.10 + 0.70 * sep_factor + rim_vel_bonus)
                        * (0.65 + 0.35 * handle_skill)
                        * corridor_open
                        * dist_factor)
                        .clamp(0.0, 0.90) as f32;
                    if p_reach_rim > 0.02 {
                        let finish_x = ctx.rim_xy.0 - ux * 1.25;
                        let finish_y = ctx.rim_xy.1 - uy * 1.25;
                        let finish_dt = (dt_flight_q + drive_dt).min(2.40);
                        let f_eval = eval_belief_shot_epv(
                            &self.geom,
                            &self.tunables,
                            &self.badges,
                            self.shot_kinematics.as_ref(),
                            belief,
                            &self.state.team_states[ctx.def_idx].active_lineup_slots,
                            &self.teams[ctx.def_idx].players,
                            ctx.def_idx,
                            t_snap,
                            [finish_x, finish_y],
                            [ux * t_drive_speed * 0.55, uy * t_drive_speed * 0.55],
                            libm::atan2(ctx.rim_xy.1 - finish_y, ctx.rim_xy.0 - finish_x),
                            ctx.attack_dir,
                            false,
                            false,
                            finish_dt,
                            0.0,
                            0.0,
                            0.0,
                            false,
                        );
                        let f_miss = (1.0
                            - f_eval.p_clean_make
                            - f_eval.p_and1
                            - f_eval.p_foul_miss
                            - f_eval.p_blk_tov)
                            .clamp(0.0, 1.0);
                        let sc_finish_ds = sc_after_ds.saturating_sub(drive_ds);
                        let f_oreb =
                            f_miss * BASE_OREB_RATE * clock_reset_value(sc_finish_ds) * 0.55;
                        let t_drive_tov = (0.045
                            + (1.0 - f32::from(t_snap.attributes[AttrIdx::BallHandle]) / 99.0)
                                * 0.075
                            + (blockers as f32) * 0.065)
                            .clamp(0.04, 0.48);
                        (1.0 - t_drive_tov) * p_reach_rim * (f_eval.epv_pts + f_oreb)
                    } else {
                        0.0_f32
                    }
                } else {
                    0.0_f32
                }
            } else {
                0.0_f32
            };

            // (4) V_create(j)：接球后继续组织/阵地重置的物理延续价值（严格 <= sit_reset，无角色硬编码与阶跃加分）
            let sit_reset = situation_reset_value(
                sc_after_ds,
                ctx.adv.situation,
                self.coach_intents[ctx.off_idx].pace_bias,
                if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
            );
            let space_fac = ((target_def_at_catch - 0.45) / 1.55).clamp(0.0, 1.0) as f32;
            let create_skill = (0.50 * f32::from(t_snap.attributes[AttrIdx::BallHandle])
                + 0.50 * f32::from(t_snap.attributes[AttrIdx::PassVision]))
                / 99.0;
            let v_create = if !t_in_backcourt {
                // 纯横向重置传球（无直接投篮/突破/二传优势）在半场非受困态存在传接耗时与防守落位折损，
                // 避免无意义外线倒球（hot-potato）压过呼唤掩护、持球试探与突破
                let bailout_or_clear =
                    ctx.my_in_backcourt || ctx.is_gathered || ctx.corridor.close_def_count >= 2;
                let space_mult = if bailout_or_clear {
                    0.70 + 0.26 * space_fac
                } else {
                    0.56 + 0.28 * space_fac
                };
                let creator_mult = 0.90 + 0.12 * create_skill;
                let base_reset = sit_reset * (space_mult * creator_mult).min(0.94);
                // 若当前在后场，推进过半场可消除 8 秒违例风险（连续函数，无跳变阈值）
                let clear_bc_ev = if ctx.my_in_backcourt {
                    ctx.bc_urgency * 0.35 * space_fac
                } else {
                    0.0_f32
                };
                base_reset + clear_bc_ev
            } else {
                (sit_reset * (0.80 + 0.10 * create_skill) * (0.75 + 0.25 * space_fac)
                    - ctx.bc_urgency * 0.35)
                    .max(0.0)
            };

            let t_pass_skill = (0.65 * f64::from(t_snap.attributes[AttrIdx::PassAccuracy])
                + 0.35 * f64::from(t_snap.attributes[AttrIdx::Strength]))
                / 99.0;
            let staleness_pen = (f32::from(ts.staleness_ticks) * 0.03).min(0.30);

            *cand_slot = Some(PassCandidateEval {
                slot: t_slot as u8,
                roster_idx: t_roster_idx,
                lead_xy,
                vel_xy: ts.vel_xy,
                recv_speed,
                dt_flight: dt_flight_q,
                sc_after_ds,
                target_def_at_catch,
                t_in_backcourt,
                target_bracing_screen,
                p_complete,
                t_pass_skill,
                v_shoot,
                v_drive,
                v_create,
                staleness_pen,
                is_tactical_dho_pair,
                is_dho_handoff: est_pass_kind_u8 == crate::physics::pass::HANDOFF,
            });
        }

        // 第二遍：1 步二传/4打3中转前瞻 V_swing(j)（纯栈数组零堆分配，将防守人前推至 t + dt_ij 后调用 L2 SSOT）
        let mut best_passes: [Option<Affordance>; 2] = [None, None];
        for (j_pos, cj_opt) in cands.iter().enumerate() {
            let Some(cj) = *cj_opt else {
                continue;
            };
            let j_snap = &self.teams[ctx.off_idx].players[cj.roster_idx];
            let mut v_swing = 0.0_f32;
            if !cj.t_in_backcourt && !cj.target_bracing_screen && cj.sc_after_ds >= 14 {
                // 在栈上将防守人位置前推至 j 接球时刻（t + dt_ij 惯性外推），消除 leg-2 抢断的时间错位
                let mut relay_belief = *belief;
                let dt_adv = cj.dt_flight.min(0.45);
                for d_pos in 0..5 {
                    let ds = &mut relay_belief.actors[ctx.def_idx * 5 + d_pos];
                    if ds.active {
                        let (nx, ny) = ctx.nav_bounds.clamp(
                            ds.pos_xy[0] + ds.vel_xy[0] * dt_adv,
                            ds.pos_xy[1] + ds.vel_xy[1] * dt_adv,
                        );
                        ds.pos_xy = [nx, ny];
                    }
                }
                for (k_pos, ck_opt) in cands.iter().enumerate() {
                    if k_pos == j_pos {
                        continue;
                    }
                    let Some(ck) = *ck_opt else {
                        continue;
                    };
                    let k_threat = ck.v_shoot.max(ck.v_drive);
                    let raw_ik_dist =
                        libm::hypot(ck.lead_xy[0] - ctx.my_xy[0], ck.lead_xy[1] - ctx.my_xy[1]);
                    // 仅当目标 k 存在真实高价值空位投篮/切入机会且直传受阻或超长时，才评估二传中转，杜绝外线无意义接力倒球
                    if ck.t_in_backcourt
                        || ck.target_bracing_screen
                        || k_threat < 1.12
                        || (ck.p_complete >= 0.86 && raw_ik_dist <= 9.5)
                    {
                        continue;
                    }
                    let raw_jk_dist =
                        libm::hypot(ck.lead_xy[0] - cj.lead_xy[0], ck.lead_xy[1] - cj.lead_xy[1]);
                    if !(1.5..=14.0).contains(&raw_jk_dist) {
                        continue;
                    }
                    let est_jk_dt = (raw_jk_dist / 15.0).clamp(0.20, 0.95);
                    let k_adv = (cj.dt_flight + est_jk_dt - ck.dt_flight).clamp(0.0, 0.35);
                    let (kx, ky) = safe_catch_bounds.clamp(
                        ck.lead_xy[0] + ck.vel_xy[0] * k_adv,
                        ck.lead_xy[1] + ck.vel_xy[1] * k_adv,
                    );
                    let k_relay_xy = [kx, ky];
                    if self.state.ball_in_frontcourt && k_relay_xy[0] * ctx.attack_dir <= 0.35 {
                        continue;
                    }
                    let jk_dist =
                        libm::hypot(k_relay_xy[0] - cj.lead_xy[0], k_relay_xy[1] - cj.lead_xy[1]);
                    if !(1.5..=14.0).contains(&jk_dist) {
                        continue;
                    }
                    let (lane_jk, _) = scan_pass_lane(
                        &relay_belief,
                        ctx.def_idx,
                        cj.lead_xy,
                        k_relay_xy,
                        jk_dist,
                        est_jk_dt,
                    );
                    if lane_jk <= 1.00 {
                        continue;
                    }
                    let lane_risk_jk = ((1.85 - lane_jk) / 1.85).clamp(0.0, 1.0);
                    let dt_jk = crate::physics::pass::dynamic_duration_s(
                        crate::physics::pass::CHEST,
                        [cj.lead_xy[0], cj.lead_xy[1], 1.35],
                        [k_relay_xy[0], k_relay_xy[1], 1.30],
                        cj.t_pass_skill,
                        lane_risk_jk,
                        f64::from(ctx.adv.clock_urgency),
                        self.tunables.physics.pass_speed_min_max,
                    );
                    let jk_ticks_q = (dt_jk * 10.0).round().clamp(2.0, 22.0) as u16;
                    let dt_jk_q = f64::from(jk_ticks_q) * 0.1;
                    if cj.sc_after_ds < jk_ticks_q + 5 {
                        continue;
                    }
                    let (_, def_jk_at_catch) = scan_pass_lane(
                        &relay_belief,
                        ctx.def_idx,
                        cj.lead_xy,
                        k_relay_xy,
                        jk_dist,
                        dt_jk_q,
                    );
                    if def_jk_at_catch <= 0.95 {
                        continue;
                    }
                    let k_snap = &self.teams[ctx.off_idx].players[ck.roster_idx];
                    let p_steal_jk =
                        crate::engine::l2_rules::pass_flight::eval_pass_interception_prob(
                            crate::enums::PassKind::Chest,
                            j_snap,
                            &self.state.team_states[ctx.def_idx].active_lineup_slots,
                            &self.teams[ctx.def_idx].players,
                            &relay_belief,
                            ctx.def_idx,
                            cj.lead_xy,
                            k_relay_xy,
                            jk_dist,
                            dt_jk_q,
                            &self.tunables,
                        );
                    let v_jk = crate::physics::pass::velocity(
                        crate::physics::pass::CHEST,
                        [cj.lead_xy[0], cj.lead_xy[1], 1.35],
                        [k_relay_xy[0], k_relay_xy[1], 1.30],
                        1.0,
                        dt_jk_q,
                    );
                    let speed_jk_3d =
                        libm::sqrt(v_jk[0] * v_jk[0] + v_jk[1] * v_jk[1] + v_jk[2] * v_jk[2]);
                    let base_loss_jk = crate::physics::pass::catch_loss_probability(
                        k_snap.attributes[AttrIdx::HandsCatch],
                        speed_jk_3d,
                        def_jk_at_catch,
                        false,
                    );
                    let long_loss_jk = crate::physics::pass::long_pass_catch_loss_extra(
                        jk_dist,
                        j_snap.attributes[AttrIdx::PassAccuracy],
                        k_snap.attributes[AttrIdx::HandsCatch],
                        ck.recv_speed,
                        false,
                    );
                    let p_loss_jk = (base_loss_jk + long_loss_jk).clamp(0.0, 0.85) as f32;
                    let p_complete_jk = ((1.0 - p_steal_jk) * (1.0 - p_loss_jk)).clamp(0.0, 1.0);
                    // 若二次传球额外耗时导致防守扑近，按球到达 k 瞬间的分离度比值折算威胁
                    let sep_retention = (def_jk_at_catch / ck.target_def_at_catch.max(0.50))
                        .clamp(0.45, 1.0) as f32;
                    // 0.88 二传时间/执行折扣：能直传必直传，仅当直传被封堵时自然走中转
                    let relay_ev = 0.80_f32 * p_complete_jk * k_threat * sep_retention;
                    if relay_ev > v_swing {
                        v_swing = relay_ev;
                    }
                }
            }

            // 第一性原理传球 EPV = (1 - P_steal) * (1 - P_catch_loss) * EPV_next(receiver) - flight_time_cost
            // < 7s 残局时对非即时接球投篮的多拍传导施加连续时间折现，促使球星残局自然接管单打
            let late_clock_w = ((70.0 - f32::from(ctx.sc_ds)) / 50.0).clamp(0.0, 1.0);
            let iso_takeover_w = if !ctx.my_in_backcourt && ctx.corridor.nearest_def_slot != 0xFF {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                    [usize::from(ctx.corridor.nearest_def_slot) % 5];
                if dr != ROSTER_IDX_NONE {
                    let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                    let iso_adv = super::shared::eval_iso_matchup_advantage(snap, d_snap);
                    ((iso_adv - 0.08).max(0.0) * 1.45
                        + late_clock_w * (iso_adv + 0.18).max(0.0) * 0.90)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let v_create_adj = cj.v_create * (1.0 - iso_takeover_w * 0.48);
            let v_drive_adj = cj.v_drive * (1.0 - iso_takeover_w * 0.30);
            let non_shoot_best = v_drive_adj.max(v_swing).max(v_create_adj);
            let non_shoot_discounted = non_shoot_best * (1.0 - late_clock_w * 0.35);
            // 仅当队友处于真实空位接球投（如协防收缩后的弱侧突分）时压过球星单打；平庸干扰投篮不打断单打
            let v_shoot_adj = if iso_takeover_w > 0.25 && cj.target_def_at_catch < 2.1 {
                cj.v_shoot * (1.0 - iso_takeover_w * 0.22)
            } else {
                cj.v_shoot
            };
            let best_after_catch = v_shoot_adj.max(non_shoot_discounted);
            let flight_time_cost = (cj.dt_flight as f32) * (0.04 + 0.16 * late_clock_w);
            let mut pass_net_ev =
                (cj.p_complete * best_after_catch - flight_time_cost - cj.staleness_pen).max(0.0);
            let direct_advantage = cj.v_shoot.max(cj.v_drive).max(v_swing);
            let since_last_pass = self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick);
            let is_recent_passer = self
                .state
                .ball
                .last_passer_roster_idx
                .is_some_and(|r| usize::from(r) % 15 == cj.roster_idx)
                && since_last_pass <= 28;
            // 基于两人当前真实物理距离与臂展包络（而非预测落点）判定贴身手递手交接
            let is_active_dho_handoff = cj.is_tactical_dho_pair && cj.is_dho_handoff;
            let bailout_needed =
                ctx.my_in_backcourt || ctx.is_gathered || ctx.corridor.close_def_count >= 2;
            // 物理反乒乓倒球：刚接球 2.8s 内若无真实空位投篮/切入优势且非当前步 DHO 手递手，禁止原地回传形成 A->B->A 死循环
            let ping_pong_risk = if is_recent_passer
                && !is_active_dho_handoff
                && !bailout_needed
                && direct_advantage < 1.04
            {
                let decay = (1.0 - (since_last_pass as f32 / 28.0)).clamp(0.25, 1.0);
                0.24 * decay
            } else {
                0.0_f32
            };
            // 掩护与手递手协同承诺：队友正在绕切接近手递手（尚未进入物理交接臂展）时，
            // 禁止持球轴心提前向绕切人乱抛传球或无故横向传走打断手递手；进入贴身交接窗口后立即免除该惩罚。
            let premature_dho_throw_risk = if !bailout_needed
                && cj.is_tactical_dho_pair
                && !cj.is_dho_handoff
                && ctx.approaching_dho_xy.is_some()
                && direct_advantage < 1.08
            {
                0.34_f32
            } else {
                0.0_f32
            };
            let screen_abort_risk = if !bailout_needed
                && !is_active_dho_handoff
                && (ctx.approaching_screener
                    || ctx.nearby_screener_xy.is_some()
                    || ctx.approaching_dho_xy.is_some())
                && direct_advantage < 1.04
            {
                0.22_f32 + premature_dho_throw_risk
            } else {
                premature_dho_throw_risk
            };

            let mut tactical_pass_align = 0.0_f32;
            if let (Some(tc), Some(step), Some(my_role)) = (tactical_ctx, active_step, my_bound_role) {
                let t_role = tc.role_bindings[usize::from(cj.slot) % 5];
                let t_dist_rim_now =
                    libm::hypot(ctx.rim_xy.0 - cj.lead_xy[0], ctx.rim_xy.1 - cj.lead_xy[1]);
                let has_offball_sep = cj.target_def_at_catch >= 1.35
                    || cj.v_shoot >= 0.92
                    || cj.v_drive >= 0.92;
                for prim in step.primitives.iter().flatten() {
                    match *prim {
                        crate::tactical_ir::CompiledCoopPrimitive::PostSeal { actor_role, .. } => {
                            if t_role == actor_role
                                && !cj.t_in_backcourt
                                && t_dist_rim_now <= 5.6
                                && !is_recent_passer
                            {
                                tactical_pass_align = tactical_pass_align.max(0.30);
                            }
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::Dho {
                            handler_role,
                            receiver_role,
                            ..
                        } => {
                            if my_role == handler_role
                                && t_role == receiver_role
                                && cj.is_dho_handoff
                            {
                                tactical_pass_align = tactical_pass_align.max(0.38);
                            } else if my_role != handler_role
                                && t_role == handler_role
                                && !cj.t_in_backcourt
                                && !is_recent_passer
                            {
                                tactical_pass_align = tactical_pass_align.max(0.26);
                            }
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::OffBallScreen {
                            beneficiary_role,
                            ..
                        } => {
                            if t_role == beneficiary_role
                                && !cj.t_in_backcourt
                                && has_offball_sep
                            {
                                tactical_pass_align = tactical_pass_align.max(0.28);
                            }
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::BallScreen {
                            handler_role,
                            screener_role,
                            ..
                        } => {
                            if my_role != handler_role
                                && t_role == handler_role
                                && !cj.t_in_backcourt
                                && !is_recent_passer
                                && !ctx.approaching_screener
                            {
                                tactical_pass_align = tactical_pass_align.max(0.22);
                            } else if my_role == handler_role
                                && t_role == screener_role
                                && used_screen_recently
                            {
                                tactical_pass_align = tactical_pass_align.max(0.30);
                            }
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::GhostSlip { actor_role, .. } => {
                            if t_role == actor_role
                                && !cj.t_in_backcourt
                                && has_offball_sep
                                && !is_recent_passer
                            {
                                tactical_pass_align = tactical_pass_align.max(0.28);
                            }
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::InboundClear { .. } => {}
                    }
                }
                tactical_pass_align *= cj.p_complete;
            }
            if tactical_pass_align > 0.0 && cj.p_complete >= 0.72 {
                let tac_base_v = situation_reset_value(
                    ctx.sc_ds.saturating_sub(5),
                    ctx.adv.situation,
                    self.coach_intents[ctx.off_idx].pace_bias,
                    if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
                );
                let tac_cont_ev = (tac_base_v * 0.98 * cj.p_complete - cj.staleness_pen).max(0.0);
                pass_net_ev = pass_net_ev.max(tac_cont_ev);
            }

            let cand = Affordance {
                kind: IntentKind::Pass,
                target_slot: cj.slot,
                target_xy: cj.lead_xy,
                expected_value: pass_net_ev,
                spacing_value: 0.0,
                coach_alignment: tactical_pass_align,
                risk_cost: ping_pong_risk + screen_abort_risk,
                commit_ticks: 2,
                abort_mask: abort_flags::ALL_LIVE_EVENTS,
            };
            let score = cand.expected_value + cand.coach_alignment - cand.risk_cost;
            if best_passes[0].is_none_or(|b| score > (b.expected_value + b.coach_alignment - b.risk_cost)) {
                best_passes[1] = best_passes[0];
                best_passes[0] = Some(cand);
            } else if best_passes[1].is_none_or(|b| score > (b.expected_value + b.coach_alignment - b.risk_cost)) {
                best_passes[1] = Some(cand);
            }
        }
        for p in best_passes.into_iter().flatten() {
            out.push(p);
        }
    }

    fn push_on_ball_post_up(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        let coach = &self.coach_intents[ctx.off_idx];
        // 4. PostUp 机会：近筐/低位且具有身高或力量错位（已收球或进攻三秒临近时不可继续背打）
        if ctx.is_gathered
            || ctx.dist_rim > 4.5
            || ctx.corridor.nearest_def_slot == 0xFF
            || self.state.players[usize::from(ctx.roster)].paint_timer_ds >= 15
        {
            return;
        }
        let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
            [usize::from(ctx.corridor.nearest_def_slot) % 5];
        if dr == ROSTER_IDX_NONE {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let mem = &harness.memory;
        let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
        let h_adv = ((ctx.height_cm - (d_snap.physical.height_cm as f32)) / 18.0).clamp(-0.3, 0.5);
        let s_adv = (ctx.strength_attr - f32::from(d_snap.attributes[AttrIdx::Strength]) / 99.0)
            .clamp(-0.3, 0.4);
        if h_adv + s_adv > 0.12 {
            let switch_punish = mem.opp_pnr_switch_ema * 0.22;
            let (px, py) = ctx.nav_bounds.clamp(
                ctx.my_xy[0] + (ctx.rim_xy.0 - ctx.my_xy[0]) * 0.35,
                ctx.my_xy[1] + (ctx.rim_xy.1 - ctx.my_xy[1]) * 0.35,
            );
            let post_xy = [px, py];
            out.push(Affordance {
                kind: IntentKind::PostUp,
                target_slot: ctx.corridor.nearest_def_slot,
                target_xy: post_xy,
                expected_value: 0.90
                    + h_adv * 0.50
                    + s_adv * 0.40
                    + switch_punish
                    + if self.active_action_has_post_seal(ctx.off_idx) {
                        0.12
                    } else {
                        0.0
                    },
                spacing_value: 0.05,
                coach_alignment: coach.paint_attack_bias * 0.12,
                risk_cost: 0.13 + f32::from(ctx.corridor.close_def_count.saturating_sub(1)) * 0.22,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
        }
    }

    fn push_on_ball_call_screen(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 5. CallScreen（单货币物理前向推演）：
        //    唯一硬约束：物理时间可行（剩余时间 >= 3.8s 足够等掩护落位并借掩护发起）。
        //    价值 = 掩护成形后的预期回合得分（以 clock_reset_value 为锚点 + 预计分离度收益 - 等待衰减）。
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[ctx.off_idx];

        let break_dx_from_rim = self.geom.corner_break_dx() - self.geom.rim_offset_m;
        let above_break = (ctx.rim_xy.0 - ctx.my_xy[0]) * ctx.attack_dir >= break_dx_from_rim;
        let hold_ticks = if harness.ball_acquired_tick > 0 {
            self.state
                .sim_tick
                .saturating_sub(harness.ball_acquired_tick)
        } else {
            ctx.pass_age
        };
        let owner_hold_s = (hold_ticks.min(u32::from(self.state.possession_tick)) as f32) * 0.1;
        let my_role = coach.slot_roles[ctx.slot % 5];
        let is_primary_initiator =
            my_role == crate::engine::l4_coach::coach_intent::OffensiveRole::PrimaryInitiator;
        let is_capable_secondary = my_role
            == crate::engine::l4_coach::coach_intent::OffensiveRole::SecondaryCreator
            && ctx.handle_attr >= 0.78;
        // M66: PostIso 以低位要位为主；其余半场概念在 InitiatingAction 阶段均可正常发起持球挡拆/手递手掩护
        let is_non_pnr_concept = self.active_action_has_post_seal(ctx.off_idx);
        let concept_stalled_ok = !is_non_pnr_concept
            || (ctx.no_adv_against_wall > 0.62 && owner_hold_s > 4.2)
            || ctx.sc_ds < 110;
        let has_step_ball_screen = self.active_step_ball_screen(ctx.off_idx).is_some();
        let min_bs_rim_dist = self.geom.paint_length_m - self.geom.rim_offset_m;
        let max_bs_rim_dist = self.geom.half_length_m - self.geom.rim_offset_m;
        let handler_drive_v = crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(
            &self.tunables,
            &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15],
        );
        let handler_drive_step_reach = handler_drive_v * super::shared::STEP_REACH_HORIZON_S;
        let in_pnr_init_zone =
            ctx.dist_rim <= self.geom.three_arc_radius_m + handler_drive_step_reach;
        let max_call_def_d = if has_step_ball_screen && in_pnr_init_zone {
            handler_drive_step_reach * super::shared::TACTICAL_SCREEN_DEF_REACH_MULT
        } else {
            // 非战术指定挡拆或 Logo 区域若无人一步内贴身压迫，不盲目原地叫挡拆，优先控球推进或直接攻击空间
            handler_drive_step_reach
        };
        let def_too_far_for_call =
            ctx.corridor.nearest_def_d >= max_call_def_d && !ctx.approaching_screener;
        if ctx.is_gathered
            || !above_break
            || (!concept_stalled_ok && !ctx.approaching_screener && !has_step_ball_screen)
            || !(min_bs_rim_dist..=max_bs_rim_dist).contains(&ctx.dist_rim)
            || def_too_far_for_call
            || (ctx.three_attr < 0.44 && !ctx.approaching_screener && !has_step_ball_screen)
            || ctx.nearby_screener_xy.is_some()
            || (harness.intent.kind == IntentKind::Drive && harness.intent.elapsed_ticks < 6)
        {
            return;
        }
        let tactical_screener_slot = self
            .tactical_context(ctx.off_idx, self.active_offensive_situation(ctx.off_idx))
            .zip(self.active_step_ball_screen(ctx.off_idx))
            .and_then(|(tc, (h_role, scr_role, _, _, _, _))| {
                if tc.role_bindings[ctx.slot % 5] == h_role {
                    (0..5)
                        .find(|&p| tc.role_bindings[p] == scr_role)
                        .map(|p| ctx.off_idx * 5 + p)
                } else {
                    None
                }
            });
        let mut designated_screener: Option<(u8, f32)> = None;
        let mut best_screener: Option<(u8, f32)> = None;
        for t_pos in 0..5 {
            let t_slot = ctx.off_idx * 5 + t_pos;
            if t_slot == ctx.slot || !belief.actors[t_slot].active {
                continue;
            }
            let tr = self.state.team_states[ctx.off_idx].active_lineup_slots[t_pos];
            if tr == ROSTER_IDX_NONE {
                continue;
            }
            let t_snap = &self.teams[ctx.off_idx].players[usize::from(tr) % 15];
            let t_scr_q = super::shared::screener_quality(t_snap);
            let s_pos = belief.actors[t_slot].pos_xy;
            let td = libm::hypot(s_pos[0] - ctx.my_xy[0], s_pos[1] - ctx.my_xy[1]);
            let t_role = coach.slot_roles[t_pos];
            let is_designated_tactical = tactical_screener_slot == Some(t_slot);
            // 非战术指定掩护人时，严禁把底角牵制射手或正在执行无球掩护的队友拉来打持球掩护
            if !is_designated_tactical
                && (matches!(
                    t_role,
                    crate::engine::l4_coach::coach_intent::OffensiveRole::CornerSpacer
                ) || belief.actors[t_slot].signal_cue
                    == crate::engine::l3_cognition::harness::PublicCue::OffBallScreen as u8)
            {
                continue;
            }
            let t_vmax = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                &self.tunables,
                t_snap,
            );
            let t_eta_s = td / t_vmax.max(super::shared::MIN_KINEMATIC_SPEED_MPS);
            let time_feasible = f64::from(ctx.sc_ds) * 0.1
                >= t_eta_s + super::shared::POST_SCREEN_ATTACK_WINDOW_S
                && t_eta_s <= super::shared::MAX_CALL_SCREEN_ETA_S;
            if !time_feasible {
                continue;
            }
            let role_scr_bonus = match t_role {
                crate::engine::l4_coach::coach_intent::OffensiveRole::RollBig
                | crate::engine::l4_coach::coach_intent::OffensiveRole::PopStretchBig
                | crate::engine::l4_coach::coach_intent::OffensiveRole::HighPostHub => 0.20_f32,
                _ => 0.0_f32,
            };
            let s_score = t_scr_q * 0.85 + role_scr_bonus - (t_eta_s as f32 * 0.25);
            if is_designated_tactical {
                designated_screener = Some((t_slot as u8, s_score));
            } else if t_scr_q >= super::shared::MIN_SCREENER_QUALITY
                && best_screener.is_none_or(|b| s_score > b.1)
            {
                best_screener = Some((t_slot as u8, s_score));
            }
        }
        if let Some((s_slot, s_score)) = designated_screener.or(best_screener) {
            let intent_wait_s = if harness.intent.kind == IntentKind::CallScreen {
                f32::from(harness.intent.elapsed_ticks) * 0.1
            } else {
                0.0
            };
            // 连续时间折现衰减：结合 wait_ticks、掩护人物理 ETA 以及近期是否实质缩短到掩护点的距离；
            // 当掩护人被卡住或超时未到位（约 1.5s-2.0s）时平滑跌破 Pass/Drive/重置，消除原地站桩停滞。
            let s_actor = &belief.actors[usize::from(s_slot)];
            let s_dx = ctx.my_xy[0] - s_actor.pos_xy[0];
            let s_dy = ctx.my_xy[1] - s_actor.pos_xy[1];
            let s_dist = libm::hypot(s_dx, s_dy);
            let tr = self.state.team_states[ctx.off_idx].active_lineup_slots[usize::from(s_slot) % 5];
            let s_vmax = if tr != ROSTER_IDX_NONE {
                crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                    &self.tunables,
                    &self.teams[ctx.off_idx].players[usize::from(tr) % 15],
                )
            } else {
                self.tunables.physics.max_offball_speed_min_max_m_s[0]
            };
            let nominal_eta_s =
                ((s_dist - 1.0).max(0.0) / s_vmax.max(super::shared::MIN_KINEMATIC_SPEED_MPS))
                    .clamp(0.0, super::shared::MAX_CALL_SCREEN_ETA_S) as f32;
            let closing_speed = if s_dist > 0.20 {
                (s_actor.vel_xy[0] * s_dx + s_actor.vel_xy[1] * s_dy) / s_dist
            } else {
                0.0
            };
            let making_progress = if s_dist <= 1.65 {
                1.0_f32
            } else {
                (closing_speed / (s_vmax * 0.45).max(1.5)).clamp(0.0, 1.0) as f32
            };
            // 仅统计前场真实等待掩护的 wait_ticks（绝不把后场运球推进耗时误算成等掩护超时），
            // 仅当同一人总控球超过 4.8s（已含后场推进）时叠加防反复切换保底时长。
            let hold_floor_s = if ctx.my_in_backcourt {
                4.5
            } else if ctx.approaching_screener {
                1.30
            } else {
                0.80
            };
            let wait_s = intent_wait_s.max((owner_hold_s - hold_floor_s).max(0.0));
            let active_approach = ctx.approaching_screener && making_progress >= 0.35;
            let (eff_wait_s, tau_s, decay_k) = if active_approach {
                (
                    (wait_s - 0.38).max(0.0),
                    (nominal_eta_s + 0.26).clamp(0.75, 1.18),
                    1.05_f32,
                )
            } else {
                (
                    (wait_s - 0.06).max(0.0),
                    0.30 + 0.18 * making_progress,
                    1.70_f32,
                )
            };
            let wait_u = (eff_wait_s / tau_s).max(0.0);
            let mut wait_discount = libm::expf(-decay_k * wait_u * wait_u);
            // 当持球人具备显著 1v1 错位优势或进入 < 7s 残局且无正在接近的掩护人时，平滑折减呼唤掩护意愿
            if !ctx.approaching_screener && ctx.corridor.nearest_def_slot != 0xFF {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                    [usize::from(ctx.corridor.nearest_def_slot) % 5];
                if dr != ROSTER_IDX_NONE {
                    let h_snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];
                    let d_snap = &self.teams[ctx.def_idx].players[usize::from(dr) % 15];
                    let iso_adv = super::shared::eval_iso_matchup_advantage(h_snap, d_snap);
                    let late_w = ((70.0 - f32::from(ctx.sc_ds)) / 50.0).clamp(0.0, 1.0);
                    let iso_w = ((iso_adv - 0.16).max(0.0) * 1.35
                        + late_w * (iso_adv + 0.12).max(0.0) * 0.80)
                        .clamp(0.0, 1.0);
                    wait_discount *= (1.0 - 0.48 * iso_w).clamp(0.42, 1.0);
                }
            }
            let sc_after_ds = ctx.sc_ds.saturating_sub(12);
            let base_v = situation_reset_value(
                sc_after_ds,
                ctx.adv.situation,
                self.coach_intents[ctx.off_idx].pace_bias,
                if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
            );
            // 挡拆分离收益：防线落位无现成优势时呼唤掩护；若掩护人已上提接近，稳住持球点等待掩护落位
            // 防守绕后（Under）对持球掩护价值的折损与持球人外线投射威胁成反比：射手可通过掩护后急停三分惩罚绕后
            let under_factor = (1.0
                - harness.memory.opp_pnr_under_ema
                    * if has_step_ball_screen {
                        1.0 - ctx.three_attr.clamp(0.0, 1.0)
                    } else {
                        1.0
                    })
                .clamp(0.0, 1.0);
            let screen_value_scale = (1.0 - ctx.closeout_blowby).clamp(0.0, 1.0)
                * (1.0 - 0.70 * ctx.adv.help_rotation_gap).clamp(0.0, 1.0)
                * under_factor;
            let raw_gain = ((s_score.clamp(0.0, 0.8) * 0.10
                + ctx.no_adv_against_wall * 0.12
                + if ctx.approaching_screener { 0.16 } else { 0.0 })
                * screen_value_scale)
                .min(0.26);
            // 期望守恒：仅主控在挡拆体系下拥有完整掩护发起增益；非主控/非挡拆体系仅作次级保底，不压过交给主控或高位轴心的战术起手传球
            let role_scale = if is_primary_initiator {
                1.0_f32
            } else if is_capable_secondary {
                0.55_f32
            } else {
                0.15_f32
            };
            let step_is_non_bs_tactic = self.active_action_step(ctx.off_idx).is_some_and(|st| {
                let has_bs = st.primitives.iter().flatten().any(|p| {
                    matches!(p, crate::tactical_ir::CompiledCoopPrimitive::BallScreen { .. })
                });
                let has_other = st.primitives.iter().flatten().any(|p| {
                    matches!(
                        p,
                        crate::tactical_ir::CompiledCoopPrimitive::PostSeal { .. }
                            | crate::tactical_ir::CompiledCoopPrimitive::Dho { .. }
                            | crate::tactical_ir::CompiledCoopPrimitive::OffBallScreen { .. }
                    )
                });
                !has_bs && has_other
            });
            let concept_scale = if step_is_non_bs_tactic && !ctx.approaching_screener {
                0.25_f32
            } else if is_non_pnr_concept {
                0.55_f32
            } else {
                1.0_f32
            };
            let gain = raw_gain * role_scale * concept_scale;
            let non_initiator_discount = if is_primary_initiator || is_capable_secondary {
                0.0_f32
            } else {
                0.08_f32
            };
            let call_ev = ((base_v * (1.0 - 0.18 * ctx.closeout_blowby)
                + gain * wait_discount
                - non_initiator_discount)
                * wait_discount)
                .max(0.0);

            out.push(Affordance {
                kind: IntentKind::CallScreen,
                target_slot: s_slot,
                // 呼唤掩护时原地持球稳住锚点，杜绝迎向掩护人漂移导致掩护几何锚点漂移与互相绕圈
                target_xy: {
                    let (cx, cy) = ctx.nav_bounds.clamp(ctx.my_xy[0], ctx.my_xy[1]);
                    [cx, cy]
                },
                expected_value: call_ev,
                spacing_value: 0.0,
                coach_alignment: {
                    let mut ca = coach.screen_bias * 0.04;
                    if let (Some(tc), Some((h_role, scr_role, _, _, _, _))) = (
                        self.tactical_context(
                            ctx.off_idx,
                            self.active_offensive_situation(ctx.off_idx),
                        ),
                        self.active_step_ball_screen(ctx.off_idx),
                    ) {
                        if tc.role_bindings[ctx.slot % 5] == h_role
                            && tc.role_bindings[usize::from(s_slot) % 5] == scr_role
                        {
                            ca += 0.22;
                        }
                    }
                    ca * wait_discount
                },
                risk_cost: ctx.bc_urgency * 0.90,
                commit_ticks: if ctx.approaching_screener && making_progress >= 0.35 {
                    super::super::chain_physics::kinematic_eta_ticks(s_dist, s_vmax, 4, 6)
                } else {
                    4
                },
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SCREEN_CONTACT,
            });
        }
    }

    fn push_on_ball_hold(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 6. Hold（单货币物理前向推演）：
        //    后场受控推进至前场发起弧，或前场暂持观察（期望 = 剩余时间重置价值 - 停滞衰减）。
        let harness = &self.player_harnesses[ctx.slot];

        let init_r = (self.geom.three_arc_radius_m + 0.65).clamp(7.2, 8.4);
        let backcourt_recovery_walkup = !ctx.is_gathered
            && ctx.my_in_backcourt
            && self.state.backcourt_8s_timer_ds <= 52
            && ctx.adv.def_set_index > 0.25
            && ctx.corridor.close_def_count == 0;
        let depth_to_rim_x = (ctx.rim_xy.0 - ctx.my_xy[0]) * ctx.attack_dir;
        let advancing_to_init_zone = backcourt_recovery_walkup
            || (!ctx.is_gathered
                && !ctx.my_in_backcourt
                && ctx.nearby_screener_xy.is_none()
                && depth_to_rim_x > init_r + 0.5
                && ctx.dist_rim > self.geom.three_arc_radius_m + 1.0
                && ctx.adv.def_set_index > 0.55);
        let paint_3s_urgent = self.state.players[usize::from(ctx.roster)].paint_timer_ds >= 12
            && self.geom.is_in_paint(ctx.my_xy[0], ctx.my_xy[1], ctx.attack_dir, 0.0);
        let hold_target_xy = if paint_3s_urgent && !ctx.is_gathered {
            // 持球人进攻三秒临近且仍有运球权：主动运出三秒区避免 L2 判罚进攻三秒失误
            compute_paint_tap_out_xy(&self.geom, ctx.nav_bounds, ctx.my_xy, ctx.attack_dir)
        } else if advancing_to_init_zone {
            let mut init_x = ctx.rim_xy.0 - ctx.attack_dir * init_r;
            let mut init_y = (ctx.my_xy[1] * 0.55).clamp(-2.8, 2.8);
            let belief = &harness.belief;
            for t_pos in 0..5 {
                let t_slot = ctx.off_idx * 5 + t_pos;
                if t_slot == ctx.slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                let d_t = libm::hypot(init_x - txy[0], init_y - txy[1]);
                if d_t < 2.4 && d_t > 0.05 {
                    let push = (2.4 - d_t) * 0.75;
                    init_x += ((init_x - txy[0]) / d_t) * push;
                    init_y += ((init_y - txy[1]) / d_t) * push;
                }
            }
            let (hx, hy) = ctx.nav_bounds.clamp(init_x, init_y);
            [hx, hy]
        } else if let Some(rxy) = ctx.approaching_dho_xy {
            // 手递手轴心稳住护球，若仍有运球权则向绕切接球人迎合一个肩宽擦肩距
            if !ctx.is_gathered {
                let d = libm::hypot(rxy[0] - ctx.my_xy[0], rxy[1] - ctx.my_xy[1]).max(0.25);
                let hw = self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15]
                    .physical
                    .shoulder_half_width_m();
                let step_m = crate::engine::l3_cognition::chain_physics::shoulder_rub_offset_m(hw, hw)
                    .min((d - hw * 2.0).max(0.0));
                let (hx, hy) = ctx.nav_bounds.clamp(
                    ctx.my_xy[0] + ((rxy[0] - ctx.my_xy[0]) / d) * step_m,
                    ctx.my_xy[1] + ((rxy[1] - ctx.my_xy[1]) / d) * step_m,
                );
                [hx, hy]
            } else {
                let (hx, hy) = ctx.nav_bounds.clamp(ctx.my_xy[0], ctx.my_xy[1]);
                [hx, hy]
            }
        } else {
            // 前场 Hold 即纯粹的持球观察/三威胁站位，绝不自行发明伪位移或向后场倒退
            let (hx, hy) = ctx.nav_bounds.clamp(ctx.my_xy[0], ctx.my_xy[1]);
            [hx, hy]
        };

        let hold_ticks = if harness.ball_acquired_tick > 0 {
            self.state
                .sim_tick
                .saturating_sub(harness.ball_acquired_tick)
        } else {
            ctx.pass_age
        };
        let owner_hold_s = (hold_ticks.min(u32::from(self.state.possession_tick)) as f32) * 0.1;
        let intent_hold_s = if harness.intent.kind == IntentKind::Hold {
            f32::from(harness.intent.elapsed_ticks) * 0.1
        } else {
            0.0
        };
        // 连续停球衰减同时锚定本回合同一持球人的真实控球时长（后场推进 4.2s，等掩护 2.2s，前场常规 1.1s），杜绝弧顶静态呆站
        let hold_grace_s = if ctx.my_in_backcourt {
            4.2_f32
        } else if ctx.approaching_screener || ctx.approaching_dho_xy.is_some() {
            0.55_f32
        } else {
            0.48_f32
        };
        let hold_elapsed_s = intent_hold_s.max((owner_hold_s - hold_grace_s).max(0.0));
        let hold_stagnation_cost = if advancing_to_init_zone {
            0.0
        } else {
            // 阵地试探/观察窗口（0.35s 内不惩罚，超期后以 2.25/s 平滑衰减，根治前场 2s+ 原地停球站桩）
            ((hold_elapsed_s - 0.35).max(0.0) * 2.25).min(2.85)
        };
        let sc_after_ds = ctx
            .sc_ds
            .saturating_sub(if advancing_to_init_zone { 12 } else { 8 });
        let base_v = situation_reset_value(
            sc_after_ds,
            ctx.adv.situation,
            self.coach_intents[ctx.off_idx].pace_bias,
            if ctx.my_in_backcourt { 0.0 } else { ctx.adv.def_set_index },
        );
        let hold_ev = if advancing_to_init_zone {
            // 受控推进过半场：高于盲目远距离Logo强投，低于真正的快攻上篮/大空位三分
            (base_v + 0.08).max(0.0)
        } else {
            let live_screen_forfeit = if ctx.nearby_screener_xy.is_some() {
                0.11_f32
            } else {
                0.0_f32
            };
            (base_v * (0.78 - 0.14 * ctx.closeout_blowby - live_screen_forfeit)
                - hold_stagnation_cost)
                .max(0.0)
        };

        out.push(Affordance {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            target_xy: hold_target_xy,
            expected_value: hold_ev,
            spacing_value: 0.0,
            coach_alignment: if ctx.approaching_dho_xy.is_some() {
                self.coach_intents[ctx.off_idx].screen_bias * 0.22
            } else {
                0.0
            },
            risk_cost: if ctx.is_gathered { 0.18 } else { 0.0 }
                + if harness.intent.kind == IntentKind::CallScreen
                    || ctx.nearby_screener_xy.is_some()
                {
                    // 掩护人落位时会带入其对位防守人，不应误判为包夹逼迫持球人提前强投
                    0.0
                } else {
                    f32::from(ctx.corridor.close_def_count.saturating_sub(1)) * 0.25
                }
                + if backcourt_recovery_walkup {
                    0.0
                } else {
                    ctx.bc_urgency * 0.95
                },
            commit_ticks: if ctx.nearby_screener_xy.is_some() { 2 } else { 4 },
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
        });
    }
}
