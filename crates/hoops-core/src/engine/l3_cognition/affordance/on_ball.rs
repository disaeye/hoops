//! L3 持球进攻可供性生成（Shoot / Drive / Pass / PostUp / CallScreen / Hold）。

use super::shared::{
    eval_belief_shot_epv, is_in_corner_trap, pass_lead_factor, scan_pass_lane, scan_rim_corridor,
    OnBallCtx,
};
use super::{Affordance, AffordanceSet};
use crate::engine::l1_physics::feasibility;
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, PublicCue};
use crate::engine::l4_coach::coach_intent::{OffensiveRole, PlayConcept};
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

impl SimulationEngine {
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
        // 严格保持 AffordanceSet::push() 插入顺序：Shoot -> Drive -> Pass -> PostUp -> CallScreen -> Hold
        self.push_on_ball_shoot(&ctx, out);
        self.push_on_ball_drive(&ctx, out);
        self.push_on_ball_passes(&ctx, out);
        self.push_on_ball_post_up(&ctx, out);
        self.push_on_ball_call_screen(&ctx, out);
        self.push_on_ball_hold(&ctx, out);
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
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
        let my_in_backcourt = my_xy[0] * attack_dir <= 0.65 || self.state.backcourt_8s_timer_ds > 0;
        let bc_urgency = if my_in_backcourt {
            0.42_f32 + (f32::from(self.state.backcourt_8s_timer_ds) / 70.0).clamp(0.0, 1.0) * 0.85
        } else {
            0.0_f32
        };
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let max_shoot_range = (self.geom.three_arc_radius_m + 2.0).max(9.2);
        let is_three =
            self.geom
                .is_in_frontcourt_three_range(my_xy[0], my_xy[1], attack_dir, max_shoot_range);
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let urgency = adv.clock_urgency;
        let set_halfcourt = adv.def_set_index * (1.0 - adv.clock_urgency);
        let no_adv_against_wall = set_halfcourt
            * (1.0 - adv.on_ball_advantage)
            * (0.45 + 0.55 * adv.rim_protection_index);

        let mut def_reach_bonus_m = [0.0_f64; 5];
        for (d_pos, bonus) in def_reach_bonus_m.iter_mut().enumerate() {
            let dr = self.state.team_states[def_idx].active_lineup_slots[d_pos];
            if dr != ROSTER_IDX_NONE {
                let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
                // 以标准外线臂展(~1.03m)和肩半宽(~0.25m)为基准，长臂宽肩防守者扩展真实走廊封堵宽度
                *bonus = ((d_snap.physical.reach_radius_m() - 1.03) * 0.55
                    + (d_snap.physical.shoulder_half_width_m() - 0.25) * 0.80)
                    .clamp(-0.12, 0.24);
            }
        }
        let corridor =
            scan_rim_corridor(belief, def_idx, my_xy, rim_xy, dist_rim, &def_reach_bonus_m);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let fin_attr = f32::from(snap.attributes[AttrIdx::Layup]) / 99.0;
        let speed_attr = f32::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0;
        let handle_attr = f32::from(snap.attributes[AttrIdx::BallHandle]) / 99.0;
        let pass_attr = f32::from(snap.attributes[AttrIdx::PassAccuracy]) / 99.0;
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
        let ft_pct =
            (0.55 + f32::from(snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38).clamp(0.55, 0.93);

        let is_gathered = self.state.players[usize::from(roster)]
            .footwork
            .dribble_status
            == crate::enums::DribbleStatus::Gathered;
        // 检查附近是否有队友正在设掩护或正上提接近设掩护（仅通过公开姿态与速度可见，双人联合承诺）
        let mut nearby_screener_xy: Option<[f64; 2]> = None;
        let mut approaching_screener = false;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let td = libm::hypot(ts.pos_xy[0] - my_xy[0], ts.pos_xy[1] - my_xy[1]);
            if ts.action_cue == PlayerActionState::SetScreen as u8 && td < 3.2 {
                nearby_screener_xy = Some(ts.pos_xy);
                approaching_screener = true;
                break;
            }
            if !my_in_backcourt && (1.3..=5.4).contains(&td) {
                let approach_v = ((my_xy[0] - ts.pos_xy[0]) * ts.vel_xy[0]
                    + (my_xy[1] - ts.pos_xy[1]) * ts.vel_xy[1])
                    / td;
                if approach_v > 0.85 {
                    let tr = self.state.team_states[off_idx].active_lineup_slots[t_pos];
                    if tr != ROSTER_IDX_NONE {
                        let t_snap = &self.teams[off_idx].players[usize::from(tr) % 15];
                        if t_snap.physical.height_cm >= 198.0
                            || f32::from(t_snap.attributes[AttrIdx::Strength]) >= 70.0
                        {
                            approaching_screener = true;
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
            is_three,
            adv,
            urgency,
            no_adv_against_wall,
            corridor,
            three_attr,
            fin_attr,
            speed_attr,
            handle_attr,
            pass_attr,
            strength_attr,
            draw_foul_attr,
            ft_pct,
            height_cm,
            pass_age,
            def_closing_v,
            closeout_blowby,
            is_gathered,
            nearby_screener_xy,
            approaching_screener,
            my_role: self.coach_intents[off_idx].slot_roles[slot % 5],
            zone_weights: [
                snap.tendencies.zone_weights[0] as f32,
                snap.tendencies.zone_weights[1] as f32,
                snap.tendencies.zone_weights[2] as f32,
                snap.tendencies.zone_weights[3] as f32,
                snap.tendencies.zone_weights[4] as f32,
            ],
        }
    }

    fn push_on_ball_shoot(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 1. Shoot 机会（L2/L3 单真值源 EPV）：直接复用 resolve::compute_shot_probabilities，
        // 彻底消除 L3 平行估算与 L2 物理结算的双真值分裂。
        if ctx.my_in_backcourt || ctx.dist_rim > ctx.max_shoot_range {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let mem = &harness.memory;
        let coach = &self.coach_intents[ctx.off_idx];
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];
        let p_self = &self.state.players[usize::from(ctx.roster)];

        let is_rim_finish = ctx.dist_rim < 2.50;
        let is_paint_floater = !is_rim_finish && ctx.dist_rim < 3.85 && !ctx.is_three;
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
            0.34,
            fatigue_penalty,
            rhythm_score,
            assist_quality,
            clutch,
        );

        let raw_def_d = if is_rim_finish {
            ctx.corridor.nearest_front_def_d
        } else {
            ctx.corridor.nearest_def_d
        };
        let eff_def_d = (raw_def_d - ctx.def_closing_v * 0.34).max(0.40);
        let contest = if is_rim_finish {
            eval.c_geom.max(ctx.corridor.corridor_contest)
        } else {
            eval.c_geom
        };

        let is_planted_catch = p_self.action_state == PlayerActionState::Catch
            && p_self.action_timer_ds > 0
            && self.state.ball.last_passer_roster_idx.is_some()
            && p_self.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick)
            && u32::from(p_self.action_timer_ds).saturating_add(ctx.pass_age) >= 8;
        let is_cs_rhythm = is_catch_and_shoot
            && ctx.def_closing_v < 3.0
            && ((ctx.is_three && ctx.three_attr >= 0.62 && eff_def_d >= 1.35)
                || (is_planted_catch && ctx.dist_rim <= 8.0 && eff_def_d > 1.75));
        let pullup_tendency_bias = (0.50 - snap.tendencies.drive_vs_pullup as f32) * 0.22
            + (0.50 - snap.tendencies.pass_vs_shoot as f32) * 0.14;
        // Avoid double-counting assist_quality already embedded in eval_belief_shot_epv
        let cs_bonus = if is_planted_catch && is_cs_rhythm {
            0.06_f32
        } else if is_cs_rhythm {
            0.02_f32
        } else {
            0.0
        };
        let is_airborne_ball =
            p_self.footwork.dribble_status == crate::enums::DribbleStatus::AirborneWithBall;
        let airborne_must_shoot = if is_airborne_ball { 2.5_f32 } else { 0.0 };
        let is_corner_three =
            ctx.is_three && libm::fabs(ctx.my_xy[1]) > self.geom.corner_three_dist_m - 0.85;
        // 对称的区域倾向亲和度：篮下/油漆区/中距离/三分统一服从球员自身 zone_weights 画像
        let cur_zone_w = if ctx.is_three {
            if is_corner_three {
                ctx.zone_weights[3]
            } else {
                ctx.zone_weights[4]
            }
        } else if is_rim_finish {
            ctx.zone_weights[0]
        } else if ctx.dist_rim < 3.85 {
            ctx.zone_weights[1]
        } else {
            ctx.zone_weights[2]
        };
        let zone_affinity_ev = if contest < 0.35 {
            (cur_zone_w * 0.18).clamp(0.0, 0.10)
        } else {
            0.0_f32
        };

        // 急停回拉（Snatch-Back / Pull-Up）：防守人转髋朝篮筐高速冲刺时，持球人利用其质心动量过冲急停干拔
        let snatch_pullup_ev = if !is_rim_finish
            && !is_catch_and_shoot
            && ctx.dist_rim >= 3.2
            && ctx.dist_rim <= self.geom.three_arc_radius_m + 0.85
            && ctx.corridor.nearest_def_slot != 0xFF
            && (ctx
                .three_attr
                .max(f32::from(snap.attributes[AttrIdx::MidRange]) / 99.0)
                >= 0.65)
        {
            let ds = &harness.belief.actors[usize::from(ctx.corridor.nearest_def_slot)];
            let to_rim_len = ctx.dist_rim.max(0.2);
            let ux = (ctx.rim_xy.0 - ctx.my_xy[0]) / to_rim_len;
            let uy = (ctx.rim_xy.1 - ctx.my_xy[1]) / to_rim_len;
            let def_v_rim = ds.vel_xy[0] * ux + ds.vel_xy[1] * uy;
            let def_face_rim = libm::cos(ds.facing_rad) * ux + libm::sin(ds.facing_rad) * uy;
            if ds.active && def_v_rim > 2.2 && def_face_rim > 0.45 {
                let commit_strength = (((def_v_rim - 2.2) / 3.0) as f32).clamp(0.0, 1.0);
                (0.06 + 0.08 * commit_strength) * (0.5 + 0.5 * ctx.handle_attr)
            } else {
                0.0
            }
        } else {
            0.0
        };
        // 执行耗时物理优势：接球即投(~0.35s)保留当前空位，而运球突破(~1.2s)期间防守人可回防 5-6m
        let cs_exec_adv = if is_cs_rhythm && ctx.is_three && eff_def_d >= 1.35 && contest < 0.24 {
            0.06 + (((eff_def_d - 1.35) / 1.4).clamp(0.0, 1.0) as f32) * 0.16
        } else {
            0.0_f32
        };
        let ev = eval.epv_pts
            + cs_bonus
            + cs_exec_adv
            + pullup_tendency_bias
            + zone_affinity_ev
            + snatch_pullup_ev
            + airborne_must_shoot;
        // 局内记忆适应：若对手防挡拆频繁绕下，外线干拔收益上扬
        let under_adapt = if ctx.is_three && eff_def_d > 1.65 {
            mem.opp_pnr_under_ema * 0.22 + (mem.pnr_under_streak.min(4) as f32) * 0.04
        } else {
            0.0
        };
        let rhythm = (mem.own_shot_rhythm_ema - 0.5) * 0.10;

        // 早攻期权成本（单真值源 EPV 缺口 + 阵地战组织期权）：
        // 仅无护框空篮与大空位接球投三分零早攻惩罚；阵地早攻急停/中投/强投需支付真实继续回合组织成本
        let open_rim_layup = is_rim_finish && ctx.corridor.shoot_corridor_protectors == 0;
        // 空位接球即投三分（NBA Open 4ft=1.22m / Wide Open 6ft=1.83m）在任何时钟下均已实现高期望优势，零耐心等待成本
        let wide_open_cs_three = is_cs_rhythm
            && ctx.three_attr >= 0.62
            && contest < 0.20
            && eff_def_d >= 1.50;
        let clock_frac = ((f32::from(ctx.sc_ds) - 60.0) / 180.0).clamp(0.0, 1.0);
        let epv_shortfall = (1.22 - eval.epv_pts).clamp(0.0, 0.75);
        let clock_option_cost = if is_airborne_ball || open_rim_layup || wide_open_cs_three {
            0.0
        } else if is_cs_rhythm {
            clock_frac * (0.16 + contest * 0.38 + epv_shortfall * 0.32)
        } else if is_paint_floater && harness.intent.kind == IntentKind::Drive {
            clock_frac * (0.20 + epv_shortfall * 0.35)
        } else {
            let early_set_extra = if ctx.is_three && !is_cs_rhythm {
                0.24_f32
            } else if !ctx.is_three && ctx.dist_rim >= 3.85 {
                0.30_f32
            } else {
                0.12_f32
            };
            clock_frac
                * (0.60 + 0.40 * ctx.adv.def_set_index)
                * (0.34 + contest * 0.46 + epv_shortfall * 0.45 + early_set_extra)
        };
        let closeout_shoot_pen = if ctx.is_three {
            ctx.closeout_blowby * 0.22
        } else {
            0.0
        };
        let wall_contested_shoot_cost = if is_airborne_ball || open_rim_layup || wide_open_cs_three
        {
            0.0
        } else {
            ctx.no_adv_against_wall * contest * 0.12
        };

        // L4 角色与非射手纪律边界：任何低三分能力球员（或 RollBig）非压哨不强拔三分
        let is_non_three_shooter = ctx.my_role == OffensiveRole::RollBig || ctx.three_attr < 0.52;
        let (role_shoot_ev, role_shoot_risk) =
            if ctx.is_three && ctx.sc_ds > 50 && !is_airborne_ball && is_non_three_shooter {
                (-0.28_f32, 0.62_f32)
            } else {
                match ctx.my_role {
                    OffensiveRole::RollBig if is_rim_finish => (0.08_f32, 0.0_f32),
                    OffensiveRole::MovementShooter | OffensiveRole::CornerSpacer
                        if ctx.is_three && contest < 0.22 =>
                    {
                        (0.03_f32, 0.0_f32)
                    }
                    OffensiveRole::PopStretchBig if ctx.is_three && contest < 0.22 => {
                        (0.03_f32, 0.0_f32)
                    }
                    _ => (0.0_f32, 0.0_f32),
                }
            };
        // 干扰投篮纪律惩罚（非压哨面对中等及以上扑防/贴防时，三分与中距离对称抑制强拔，优先突破、挡拆或传导）
        let heavy_contest_jumper_pen =
            if ctx.is_three && ctx.sc_ds > 50 && !is_airborne_ball && contest >= 0.18 {
                ((contest - 0.18) * 0.65 + 0.14).min(0.52)
            } else if !ctx.is_three
                && !is_rim_finish
                && ctx.sc_ds > 40
                && !is_airborne_ball
                && (contest >= 0.24 || (ctx.dist_rim >= 5.2 && contest >= 0.10))
            {
                let long_two_pen = if ctx.dist_rim >= 5.2 { 0.16_f32 } else { 0.0_f32 };
                (((contest - 0.22).max(0.0) * 0.65) + 0.12 + long_two_pen).min(0.55)
            } else {
                0.0_f32
            };
        // M10-A: 2-for-1 节末加速窗口（非末节领先时，28..38s 且进攻时间充裕）与末节领先控时（<24s 且领先 >=3 分）
        let off_score = self.state.team_states[ctx.off_idx].score_on_court;
        let def_score = self.state.team_states[ctx.def_idx].score_on_court;
        let two_for_one_window = (280..=380).contains(&self.state.game_clock_ds)
            && ctx.sc_ds >= 140
            && (self.state.quarter < 4 || off_score <= def_score);
        let leading_bleed_clock = self.state.quarter >= 4
            && self.state.game_clock_ds <= 240
            && off_score >= def_score.saturating_add(3)
            && ctx.sc_ds > 70;
        let game_clock_shoot_ev = if two_for_one_window { 0.09_f32 } else { 0.0 };
        let game_clock_shoot_risk = if leading_bleed_clock && !open_rim_layup {
            0.14_f32
        } else {
            0.0
        };
        let shoot_risk = eval.p_blk_tov * 1.15
            + contest * if is_rim_finish { 0.06 } else { 0.10 }
            + wall_contested_shoot_cost
            + closeout_shoot_pen
            + clock_option_cost
            + role_shoot_risk
            + heavy_contest_jumper_pen
            + game_clock_shoot_risk
            + if ctx.dist_rim > self.geom.three_arc_radius_m + 1.10 {
                0.24
            } else {
                0.0
            };
        out.push(Affordance {
            kind: IntentKind::Shoot,
            target_slot: ctx.corridor.nearest_def_slot,
            target_xy: [ctx.rim_xy.0, ctx.rim_xy.1],
            expected_value: ev
                + role_shoot_ev
                + under_adapt
                + rhythm
                + game_clock_shoot_ev
                + ctx.urgency * 0.65
                + if ctx.sc_ds <= 35 { 0.20 } else { 0.0 },
            spacing_value: 0.0,
            coach_alignment: if ctx.is_three {
                coach.spacing_bias * 0.08
            } else {
                coach.paint_attack_bias * 0.08
            },
            risk_cost: shoot_risk,
            commit_ticks: 2,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
        });
    }

    fn push_on_ball_drive(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 2. Drive 机会：全场统一效用模型（后场受 8 秒规则紧迫度自然前推，前场评估攻扑防与突破走廊 ΔT）
        if ctx.is_gathered || ctx.dist_rim <= 1.65 {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[ctx.off_idx];
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];

        let (def_speed, def_lat) = if ctx.corridor.nearest_def_slot != 0xFF {
            let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
                [usize::from(ctx.corridor.nearest_def_slot) % 5];
            if dr != ROSTER_IDX_NONE {
                let d_attrs = &self.teams[ctx.def_idx].players[usize::from(dr) % 15].attributes;
                (
                    f32::from(d_attrs[AttrIdx::TopSpeed]) / 99.0,
                    f32::from(d_attrs[AttrIdx::LateralAgility]) / 99.0,
                )
            } else {
                (0.75, 0.75)
            }
        } else {
            (0.70, 0.70)
        };
        let my_lat = f32::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
        let mobility_mismatch =
            ((0.5 * (ctx.speed_attr + my_lat)) - (0.5 * (def_speed + def_lat))).clamp(-0.35, 0.35);
        let to_rim_x = ctx.rim_xy.0 - ctx.my_xy[0];
        let to_rim_y = ctx.rim_xy.1 - ctx.my_xy[1];
        let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.1);
        let ux = to_rim_x / to_rim_len;
        let uy = to_rim_y / to_rim_len;
        // 防守人是否偏离球-筐连线，或处于高速扑防失衡态（攻扑防带来巨大 ΔT 突破优势）
        let rel_dx = ctx.corridor.nearest_def_xy[0] - ctx.my_xy[0];
        let rel_dy = ctx.corridor.nearest_def_xy[1] - ctx.my_xy[1];
        let along = rel_dx * ux + rel_dy * uy;
        let lateral = libm::fabs(rel_dx * uy - rel_dy * ux);
        let angle_adv = (if along < 0.2 {
            0.38_f32
        } else {
            (lateral as f32 * 0.28).min(0.35)
        } + ctx.closeout_blowby * 0.48)
            .min(0.75);
        let speed_adv = (ctx.speed_attr - def_speed) * 0.45 + (ctx.handle_attr - 0.68) * 0.20;
        // 变向反切博弈（Counter-Drive / Crossover）：
        // 通过自身视野观测主防人横向速度，若其重心正向一侧高速横移，主动反方向变向攻击其失衡侧
        let cross = rel_dx * uy - rel_dy * ux;
        let def_v_lat = if ctx.corridor.nearest_def_slot != 0xFF {
            let ds = &belief.actors[usize::from(ctx.corridor.nearest_def_slot)];
            if ds.active {
                ds.vel_xy[0] * (-uy) + ds.vel_xy[1] * ux
            } else {
                0.0
            }
        } else {
            0.0
        };
        let def_lat_committed = !ctx.my_in_backcourt
            && ctx.dist_rim >= 3.4
            && along > 0.15
            && ctx.corridor.nearest_def_d < 2.85
            && libm::fabs(def_v_lat) > 1.35;
        let side_sign = if def_lat_committed {
            if def_v_lat > 0.0 {
                -1.0
            } else {
                1.0
            }
        } else if cross >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let counter_cross_adv = if def_lat_committed {
            (((libm::fabs(def_v_lat) - 1.35) / 2.6) as f32).clamp(0.0, 1.0)
                * (0.14 + 0.14 * ctx.handle_attr)
        } else {
            0.0
        };
        let angle_adv = (angle_adv + counter_cross_adv).min(0.85);
        let drive_step = if ctx.my_in_backcourt || ctx.dist_rim > 11.0 {
            (ctx.dist_rim * 0.45).clamp(3.0, 6.0)
        } else {
            (ctx.dist_rim * 0.78).clamp(2.2, 5.2)
        };
        let lateral_shift = if ctx.dist_rim < 3.8 {
            0.35
        } else if ctx.my_in_backcourt {
            0.50
        } else if def_lat_committed {
            1.05
        } else {
            0.68
        };
        let (mut drive_tx, mut drive_ty) = if let Some(sxy) = ctx.nearby_screener_xy {
            // 挡拆 Use vs Reject 几何博弈（180° 对称）：
            // 若单防人提前封堵/冰封掩护侧，直接反向拒绝掩护（Reject）直插空虚侧；
            // 否则紧贴掩护人外侧肩膀（~1.15m 擦肩）绕过，把追防人挂上掩护墙。
            let scr_cross = (sxy[0] - ctx.my_xy[0]) * uy - (sxy[1] - ctx.my_xy[1]) * ux;
            let scr_side = if scr_cross > 1.0e-6 {
                1.0
            } else if scr_cross < -1.0e-6 {
                -1.0
            } else {
                1.0
            };
            let def_overplaying_screen = (cross * scr_side) > 0.35 && lateral > 0.35;
            if def_overplaying_screen {
                // Reject：(-uy, ux) * scr_side 指向远离掩护人一侧，直接反切空虚侧
                ctx.nav_bounds.clamp(
                    ctx.my_xy[0] + ux * 3.4 - uy * scr_side * 1.15,
                    ctx.my_xy[1] + uy * 3.4 + ux * scr_side * 1.15,
                )
            } else {
                // Use：(-uy, ux) * (-scr_side) 指向掩护人外侧肩部，擦肩绕过将追防人挂上掩护墙
                ctx.nav_bounds.clamp(
                    sxy[0] + ux * 2.8 - uy * (-scr_side) * 0.95,
                    sxy[1] + uy * 2.8 + ux * (-scr_side) * 0.95,
                )
            }
        } else if ctx.dist_rim < 3.4 {
            // 已突入油漆区：直杀篮下完成终结或制造真实身体对抗犯规
            ctx.nav_bounds.clamp(
                ctx.rim_xy.0 - ctx.attack_dir * 0.85,
                (ctx.my_xy[1] * 0.35).clamp(-1.4, 1.4),
            )
        } else {
            ctx.nav_bounds.clamp(
                ctx.my_xy[0] + ux * drive_step - uy * side_sign * lateral_shift,
                ctx.my_xy[1] + uy * drive_step + ux * side_sign * lateral_shift,
            )
        };
        // 若突破/推进目标靠近无球队友，略微绕开队友身位（避免持球人主动撞队友）
        for t_pos in 0..5 {
            let t_slot = ctx.off_idx * 5 + t_pos;
            if t_slot == ctx.slot || !belief.actors[t_slot].active {
                continue;
            }
            let txy = belief.actors[t_slot].pos_xy;
            let d_t = libm::hypot(drive_tx - txy[0], drive_ty - txy[1]);
            if d_t < 2.2 && d_t > 0.05 {
                let push = (2.2 - d_t) * 0.60;
                (drive_tx, drive_ty) = ctx.nav_bounds.clamp(
                    drive_tx + ((drive_tx - txy[0]) / d_t) * push,
                    drive_ty + ((drive_ty - txy[1]) / d_t) * push,
                );
            }
        }

        // 统计突破前进走廊上的稳定阻挡防守人（正在高速扑防失衡的防守人不计为稳定站位阻挡者）
        let mut path_blockers = 0u8;
        for d_pos in 0..5 {
            let d_slot = ctx.def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            if d_slot as u8 == ctx.corridor.nearest_def_slot && ctx.closeout_blowby >= 0.35 {
                continue;
            }
            let vx = ds.pos_xy[0] - ctx.my_xy[0];
            let vy = ds.pos_xy[1] - ctx.my_xy[1];
            let proj = vx * ux + vy * uy;
            let perp = libm::fabs(vx * uy - vy * ux);
            if proj > 0.25 && proj < (ctx.dist_rim + 0.4).min(5.2) && perp < 1.15 {
                path_blockers += 1;
            }
        }
        // 统计外线已拉开的空间接应点（用于评估突破吸引协防后的突分增值）
        let mut spaced_shooters = 0u8;
        for t_pos in 0..5 {
            let t_slot = ctx.off_idx * 5 + t_pos;
            if t_slot == ctx.slot || !belief.actors[t_slot].active {
                continue;
            }
            let txy = belief.actors[t_slot].pos_xy;
            if self.geom.is_in_frontcourt_three_range(
                txy[0],
                txy[1],
                ctx.attack_dir,
                self.geom.three_arc_radius_m + 1.56,
            ) && libm::hypot(txy[0] - ctx.my_xy[0], txy[1] - ctx.my_xy[1]) > 3.5
            {
                spaced_shooters += 1;
            }
        }
        // 1-Step Bellman 纯物理延续 EPV（与 Shoot / Pass 同量纲，零叠加伪通胀）：
        // 使用可达油漆区护框者与前进走廊阻挡者的联合阻力（避免同一防守人重复扣减），并温和化三分线起手距离折损。
        let dist_slope = 0.044 - ctx.closeout_blowby.clamp(0.0, 1.0) * 0.014;
        let dist_factor =
            (1.0 - ((ctx.dist_rim - 2.6).max(0.0) as f32) * dist_slope).clamp(0.64, 1.0);
        let primary_obs = f32::from(ctx.corridor.paint_rim_protectors.max(path_blockers)).min(2.0);
        let secondary_obs =
            f32::from(ctx.corridor.paint_rim_protectors.min(path_blockers)).min(1.0);
        let p_finish_make = (0.40 + ctx.fin_attr * 0.22 + angle_adv * 0.24 + speed_adv * 0.18
            - primary_obs * 0.13
            - secondary_obs * 0.05)
            .clamp(0.16, 0.78);
        let opp_in_bonus = crate::rules::is_team_in_bonus(
            &self.state.team_states[ctx.def_idx],
            self.state.quarter,
            self.state.game_clock_ds,
            &self.ruleset.fouls,
            1,
        );
        let p_foul = (0.09
            + f32::from(ctx.corridor.paint_rim_protectors).min(2.0) * 0.04
            + ctx.closeout_blowby * 0.06
            + ctx.draw_foul_attr * 0.05
            + if opp_in_bonus { 0.035 } else { 0.0 }
            + (ctx.strength_attr - 0.65).max(0.0) * 0.04)
            .clamp(0.06, 0.28);
        let bonus_attack_ev = if opp_in_bonus && !ctx.my_in_backcourt {
            0.045 * (0.55 + ctx.draw_foul_attr * 0.45) * ctx.ft_pct
        } else {
            0.0
        };
        let speed_mismatch_hunt_ev =
            if !ctx.my_in_backcourt && ctx.dist_rim >= 4.0 && mobility_mismatch > 0.18 {
                (mobility_mismatch - 0.18).clamp(0.0, 0.22) * 0.45
            } else {
                0.0
            };
        let drive_tendency_bias = (snap.tendencies.drive_vs_pullup as f32 - 0.50) * 0.22;
        let finish_and_ft_ev = dist_factor
            * ((1.0 - p_foul) * p_finish_make * 2.0 + p_foul * 2.0 * ctx.ft_pct)
            + drive_tendency_bias
            + bonus_attack_ev
            + speed_mismatch_hunt_ev;
        // 仅在突入中近距且外线有拉开射手时计入真实突分延续期权价值，以及掩护/后场8秒推进价值
        let kickout_creation_ev = if spaced_shooters >= 1
            && ctx.dist_rim >= 3.6
            && ctx.dist_rim < 5.8
            && ctx.corridor.paint_rim_protectors >= 1
        {
            0.04_f32
        } else {
            0.0
        };
        let screen_bonus = if ctx.nearby_screener_xy.is_some() {
            0.14_f32
        } else {
            0.0
        };
        let bc_advance_ev = if ctx.my_in_backcourt {
            ctx.bc_urgency * 0.90 + coach.pace_bias * 0.16
        } else if ctx.adv.def_set_index < 0.50 && path_blockers == 0 {
            (1.0 - ctx.adv.def_set_index) * 0.22
        } else {
            0.0
        };
        let drive_ev = finish_and_ft_ev + kickout_creation_ev + screen_bonus + bc_advance_ev;

        // 全前场连续物理遏制代价（绝不在 4.0m / 3.2m 内突降为 0）：
        // 由主防人在球-筐轴上的投影 along、横向偏移 lateral、path_blockers 与油漆区护框连续决定。
        let frontcourt_contain = !ctx.my_in_backcourt
            && ctx.dist_rim <= self.geom.three_arc_radius_m + 2.5
            && ctx.corridor.nearest_def_d < 2.70
            && along > 0.15
            && lateral < 1.15
            && ctx.closeout_blowby < 0.22
            && ctx.nearby_screener_xy.is_none();
        let empty_paint_relief = if ctx.corridor.paint_rim_protectors == 0 {
            0.85_f32
        } else {
            1.0_f32
        };
        let stall_pen = (f32::from(self.player_harnesses[ctx.slot].drive_stall_ticks) / 3.0)
            .clamp(0.0, 1.0)
            * 0.28;
        let contain_pen = if frontcourt_contain {
            let d_fac = ((2.70 - ctx.corridor.nearest_def_d) / 1.85).clamp(0.25, 1.0) as f32;
            let align_fac = ((1.15 - lateral) / 1.15).clamp(0.15, 1.0) as f32;
            let iso_relief =
                (speed_adv.max(0.0) * 0.20 + (mobility_mismatch - 0.10).max(0.0) * 0.36).min(0.16);
            (d_fac * align_fac * 0.34 * empty_paint_relief - iso_relief).max(0.0) + stall_pen
        } else {
            stall_pen
        };
        let squared_up_wall = path_blockers >= 1
            && lateral < 0.85
            && ctx.closeout_blowby < 0.25
            && ctx.nearby_screener_xy.is_none();
        let p_tov = (0.055
            + (1.0 - ctx.handle_attr) * 0.075
            + if squared_up_wall { 0.10 } else { 0.0 }
            + f32::from(ctx.corridor.close_def_count.saturating_sub(1)) * 0.13)
            .clamp(0.04, 0.44);
        let wall_cost = if !ctx.my_in_backcourt && ctx.nearby_screener_xy.is_none() {
            ctx.no_adv_against_wall * 0.24 * empty_paint_relief
                + if ctx.dist_rim > self.geom.three_arc_radius_m + 1.2
                    && ctx.adv.def_set_index > 0.55
                {
                    // 面对落位半场防守在 Logo 区禁止直接爆发冲筐（应走受控 Hold 推进至发起弧）
                    0.34
                } else {
                    0.0
                }
        } else {
            0.0
        };
        // 底角陷阱逃逸：被逼近底角边底线时惩罚继续往边底线运球，转而向翼侧/中路回撤脱困
        let in_corner_trap = !ctx.my_in_backcourt && is_in_corner_trap(&self.geom, ctx.my_xy);
        let mut corner_escape_ev = 0.0_f32;
        let mut corner_trap_risk = 0.0_f32;
        if in_corner_trap {
            let moving_deeper_corner = libm::fabs(drive_tx) > libm::fabs(ctx.my_xy[0]) - 0.35
                && libm::fabs(drive_ty) > libm::fabs(ctx.my_xy[1]) - 0.35;
            if moving_deeper_corner || ctx.corridor.nearest_def_d < 2.1 {
                let y_sign = if ctx.my_xy[1] >= 0.0 { 1.0 } else { -1.0 };
                let (esc_x, esc_y) = ctx.nav_bounds.clamp(
                    ctx.rim_xy.0 - ctx.attack_dir * 4.6,
                    y_sign * (self.geom.half_width_m - 3.6).max(2.6),
                );
                drive_tx = esc_x;
                drive_ty = esc_y;
                corner_escape_ev = 0.14_f32;
                if ctx.corridor.close_def_count >= 2 {
                    corner_trap_risk = 0.22_f32;
                }
            } else {
                corner_trap_risk = 0.26_f32;
            }
        }
        // 角色突破倾向偏置：RollBig 抑制外线单打；射手面对护框重兵抑制硬突；核心持球点适度强化发起
        let (role_drive_ev, role_drive_risk) = match ctx.my_role {
            OffensiveRole::RollBig if !ctx.my_in_backcourt && ctx.dist_rim > 5.5 => {
                (-0.14_f32, 0.36_f32)
            }
            OffensiveRole::MovementShooter
                if !ctx.my_in_backcourt
                    && ctx.corridor.paint_rim_protectors >= 1
                    && ctx.closeout_blowby < 0.30 =>
            {
                (0.0_f32, 0.14_f32)
            }
            OffensiveRole::CornerSpacer
                if !ctx.my_in_backcourt
                    && ctx.corridor.paint_rim_protectors >= 1
                    && ctx.closeout_blowby < 0.30 =>
            {
                (0.0_f32, 0.18_f32)
            }
            OffensiveRole::PrimaryInitiator | OffensiveRole::SecondaryCreator => {
                // 突破倾向完全服从球员自身 drive_vs_pullup 画像，不再一刀切硬加突破偏置
                let drive_pref = ((snap.tendencies.drive_vs_pullup as f32) - 0.50).max(0.0) * 0.12;
                (drive_pref, 0.0_f32)
            }
            _ => (0.0_f32, 0.0_f32),
        };
        let early_set_drive_pen = if !ctx.my_in_backcourt
            && ctx.nearby_screener_xy.is_none()
            && ctx.closeout_blowby < 0.25
            && ctx.adv.def_set_index > 0.50
            && ctx.sc_ds > 95
        {
            let early_frac = ((f32::from(ctx.sc_ds) - 95.0) / 145.0).clamp(0.0, 1.0);
            early_frac * ctx.adv.def_set_index * (1.0 - ctx.adv.on_ball_advantage) * 0.34
        } else {
            0.0_f32
        };
        // 执行耗时防线恢复成本：外线无掩护强突已落位护框阵地，突破耗时内协防可收拢封堵
        let drive_help_recovery_cost = if !ctx.my_in_backcourt
            && ctx.dist_rim > 4.2
            && ctx.nearby_screener_xy.is_none()
            && ctx.closeout_blowby < 0.25
            && ctx.corridor.paint_rim_protectors >= 1
        {
            ctx.adv.rim_protection_index * 0.12
        } else {
            0.0_f32
        };
        // 遭遇双人合围/夹击时继续运球硬冲风险激增（应自然转入 4 打 3 分球）
        let double_team_drive_pen = if !ctx.my_in_backcourt
            && ctx.dist_rim > 2.6
            && ctx.corridor.close_def_count >= 2
        {
            0.22_f32
        } else {
            0.0_f32
        };
        // 双人掩护联合承诺：队友正在上提设掩护且防线已落位、剩余时间物理足够(>=3.8s)时，等待掩护成形而非提前硬撞墙
        let wait_for_screen_pen = if ctx.approaching_screener
            && ctx.nearby_screener_xy.is_none()
            && ctx.no_adv_against_wall > 0.10
            && ctx.sc_ds >= 38
        {
            0.20_f32
        } else {
            0.0_f32
        };
        let drive_risk = p_tov * 1.05
            + contain_pen
            + wall_cost
            + early_set_drive_pen
            + drive_help_recovery_cost
            + double_team_drive_pen
            + wait_for_screen_pen
            + role_drive_risk
            + corner_trap_risk;
        out.push(Affordance {
            kind: IntentKind::Drive,
            target_slot: ctx.corridor.nearest_def_slot,
            target_xy: [drive_tx, drive_ty],
            expected_value: drive_ev + role_drive_ev + corner_escape_ev + ctx.urgency * 0.20,
            spacing_value: 0.06,
            coach_alignment: coach.paint_attack_bias * 0.08 + coach.star_usage_bias * 0.05,
            risk_cost: drive_risk,
            commit_ticks: 4,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::DEFENDER_OPENED_LANE
                | abort_flags::ARRIVED_TARGET,
        });
    }

    fn push_on_ball_passes(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 3. Pass 机会：遍历己方队友（基于 WorldBelief，使用物理拦截求解器 + 公开要球/顺下手势评估）
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let mem = &harness.memory;
        let coach = &self.coach_intents[ctx.off_idx];
        let snap = &self.teams[ctx.off_idx].players[usize::from(ctx.roster) % 15];

        let pass_skill_f64 = (0.65 * f64::from(snap.attributes[AttrIdx::PassAccuracy])
            + 0.35 * f64::from(snap.attributes[AttrIdx::Strength]))
            / 99.0;
        let pass_speed_mps = 14.0 * (0.88 + 0.24 * pass_skill_f64);
        let mut best_passes: [Option<Affordance>; 2] = [None, None];
        for t_pos in 0..5 {
            let t_slot = ctx.off_idx * 5 + t_pos;
            if t_slot == ctx.slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let tr = self.state.team_states[ctx.off_idx].active_lineup_slots[t_pos];
            if tr == ROSTER_IDX_NONE {
                continue;
            }
            let t_snap = &self.teams[ctx.off_idx].players[usize::from(tr) % 15];
            // 物理拦截提前量求解（静止定点射手零过冲；空切/顺下行进间喂球；出界则平滑回缩或跳过）
            let raw_lead = pass_lead_factor(ts.pos_xy, ts.vel_xy, ctx.rim_xy, ts.signal_cue);
            let raw_pass_dist =
                libm::hypot(ts.pos_xy[0] - ctx.my_xy[0], ts.pos_xy[1] - ctx.my_xy[1]);
            let dist_decay =
                (1.0 - ((raw_pass_dist - 8.5).max(0.0) / 14.0) * 0.55).clamp(0.45, 1.0);
            let lead_factor = raw_lead * dist_decay;
            let init_eff_speed = (pass_speed_mps
                * crate::physics::pass::long_pass_drag_factor(raw_pass_dist))
            .max(9.5);
            let Some(lead_xy) = feasibility::solve_intercept_xy(
                &self.geom,
                ctx.my_xy,
                ts.pos_xy,
                ts.vel_xy,
                init_eff_speed,
                lead_factor,
            ) else {
                continue;
            };
            // 规则边界约束：绝不传球给已踩线出界或落点超出界内安全边距的队友（保留底角三分 0.35m 边线站位）
            let safe_catch_bounds = self.geom.inbounds_nav_bounds_xy(0.55, 0.35);
            if self.geom.is_out_of_bounds(ts.pos_xy[0], ts.pos_xy[1])
                || safe_catch_bounds.violation(lead_xy[0], lead_xy[1]) > 0.0
            {
                continue;
            }
            let pass_dist = libm::hypot(lead_xy[0] - ctx.my_xy[0], lead_xy[1] - ctx.my_xy[1]);
            let max_pass_dist = (self.geom.half_length_m * 1.45).max(16.5);
            if pass_dist < 1.6 || pass_dist > max_pass_dist {
                continue;
            }
            // 计算传球走廊最近防守人距离（截断风险）
            let (min_lane_def, target_nearest_def) =
                scan_pass_lane(belief, ctx.def_idx, ctx.my_xy, lead_xy, pass_dist);
            let t_dist_rim = libm::hypot(ctx.rim_xy.0 - lead_xy[0], ctx.rim_xy.1 - lead_xy[1]);
            let pass_three_max = self.geom.three_arc_radius_m + 1.26;
            let extra_look_three_max = self.geom.three_arc_radius_m + 1.16;
            let t_is_three = self.geom.is_in_frontcourt_three_range(
                lead_xy[0],
                lead_xy[1],
                ctx.attack_dir,
                pass_three_max,
            );
            // 1-Step Bellman 物理传球 EPV（平滑扑防时间物理，废除 0.86 硬崖与非物理通胀）：
            // EPV_pass(j) = P(catch) * max(EPV_catch_and_shoot(j), EPV_closeout_drive(j), EPV_roll_or_cut_finish(j))
            //               - P(tov) * EPV_opp_transition
            let eff_pass_speed =
                (pass_speed_mps * crate::physics::pass::long_pass_drag_factor(pass_dist)).max(9.5);
            let pass_flight_t = (pass_dist / eff_pass_speed).clamp(0.10, 1.65);
            let closeout_travel = (pass_flight_t - 0.12).max(0.0) * 3.6;
            let expected_catch_def_d = (target_nearest_def - closeout_travel).max(0.45);
            let t_contest = ((2.30 - expected_catch_def_d) / 1.75).clamp(0.0, 1.0) as f32;
            let t_open = ((expected_catch_def_d - 0.85) / 1.85).clamp(0.0, 1.0) as f32;
            let t_three = f32::from(t_snap.attributes[AttrIdx::ThreePoint]) / 99.0;
            let t_fin = f32::from(t_snap.attributes[AttrIdx::Layup]) / 99.0;
            let t_speed = f32::from(t_snap.attributes[AttrIdx::TopSpeed]) / 99.0;

            // 1) 接球直接投篮/终结期望（单真值源：直接复用 L2 compute_shot_probabilities）
            let epv_catch_and_shoot = if t_dist_rim > pass_three_max {
                0.76 + 0.14 * t_open
            } else {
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
                    [ts.vel_xy[0] * 0.35, ts.vel_xy[1] * 0.35],
                    libm::atan2(ctx.rim_xy.1 - lead_xy[1], ctx.rim_xy.0 - lead_xy[0]),
                    ctx.attack_dir,
                    true,
                    false,
                    pass_flight_t,
                    0.12,
                    0.0,
                    0.12,
                    false,
                );
                // 传球人评估队友接球投篮净期望（扣除封盖风险；后场非快攻长传封顶防盲目长传）
                let t_net_cs = (t_eval.epv_pts - t_eval.p_blk_tov * 1.15).max(0.15);
                if ctx.my_in_backcourt && (pass_dist > 8.5 || target_nearest_def < 3.8) {
                    t_net_cs.min(0.84)
                } else {
                    t_net_cs
                }
            };

            // 2) 接球攻扑防突破期望（Closeout Drive）：防守人需长距离扑防时接球人拥有天然攻扑防优势
            let epv_closeout_drive = if t_dist_rim >= 3.2
                && t_dist_rim <= pass_three_max + 0.8
                && target_nearest_def > 1.85
                && t_open > 0.25
            {
                ((0.44 + t_fin * 0.20 + t_speed * 0.14)
                    * (0.72 + 0.28 * t_open)
                    * 2.0
                    * (1.0 - ctx.adv.rim_protection_index * 0.28))
                    .min(1.12)
            } else {
                0.0
            };

            // 3) 顺下/空切行进间喂球终结期望（Roll or Cut Finish）：仅凭公开速度与公开手势 SlipOrRoll/CallForBall
            let t_to_rim_x = ctx.rim_xy.0 - ts.pos_xy[0];
            let t_to_rim_y = ctx.rim_xy.1 - ts.pos_xy[1];
            let t_raw_d_rim = libm::hypot(t_to_rim_x, t_to_rim_y).max(0.2);
            let t_vel_to_rim =
                (ts.vel_xy[0] * t_to_rim_x + ts.vel_xy[1] * t_to_rim_y) / t_raw_d_rim;
            let ts_cue = PublicCue::from_u8(ts.signal_cue);
            let epv_roll_or_cut_finish = if t_dist_rim < 4.8
                && (t_vel_to_rim > 1.2
                    || ts_cue == PublicCue::SlipOrRoll
                    || (ts_cue == PublicCue::CallForBall && t_dist_rim < 3.6))
            {
                let fut_d_rim = (t_dist_rim - t_vel_to_rim.max(0.0) * 0.35).max(0.8);
                let roll_prox = ((4.6 - fut_d_rim) / 3.4).clamp(0.0, 1.0) as f32;
                let stride_boost = (t_vel_to_rim.clamp(0.0, 5.0) as f32 / 5.0) * 0.10;
                ((0.52 + t_fin * 0.24 + stride_boost) * (1.0 - t_contest * 0.42) * 2.0)
                    * (0.72 + 0.28 * roll_prox)
            } else {
                0.0
            };

            // 物理截断失误概率 P(tov) 与接球成功率 P(catch) = 1 - P(tov)
            // 外线长距离高吊传球（飞行 1.4-2.0s）极易被防守闭合破坏，须显式计入飞行失误风险
            let lob_flight_risk = if min_lane_def < 1.05 && pass_dist >= 6.5 && t_dist_rim > 3.5 {
                0.14_f32
            } else {
                0.0_f32
            };
            let p_tov = (if min_lane_def < 0.95 {
                0.52 - ctx.pass_attr * 0.12
            } else if min_lane_def < 1.55 {
                0.20 - ctx.pass_attr * 0.06
            } else if min_lane_def < 2.10 {
                0.06 - ctx.pass_attr * 0.02
            } else {
                0.015
            } + (pass_dist as f32 * 0.007
                + (pass_dist as f32 - 10.0).max(0.0) * 0.022)
                .min(0.32)
                + lob_flight_risk)
                .clamp(0.015, 0.72);
            let p_catch = 1.0 - p_tov;
            let epv_opp_transition = 1.25_f32;
            let tov_cost = p_tov * epv_opp_transition;

            let ticks_since_catch = ctx.pass_age;
            let receiver_gained_adv = expected_catch_def_d > 2.35 || epv_roll_or_cut_finish >= 1.15;
            let recent_return_pen = if self.state.ball.last_passer_roster_idx == Some(tr)
                && ticks_since_catch <= 30
                && !receiver_gained_adv
            {
                if ticks_since_catch <= 14 {
                    0.38_f32
                } else {
                    0.24_f32
                }
            } else {
                0.0
            };
            let genuine_extra_look = (t_is_three
                && t_dist_rim <= extra_look_three_max
                && expected_catch_def_d > 1.95
                && t_three >= 0.66)
                || (t_dist_rim < 2.6 && expected_catch_def_d > 1.35)
                || epv_roll_or_cut_finish >= 1.15;
            let hot_potato_pen =
                if ticks_since_catch < 6 && !genuine_extra_look && ctx.corridor.close_def_count < 2
                {
                    0.18_f32
                } else {
                    0.0
                };

            // 4) 前场安全传导延续价值（Ball-Movement Continuation EPV）：
            // 球的飞行速度（14-16 m/s）远快于防守轮转速度（5-7 m/s），安全转移球可重置攻击角度、
            // 牵动协防并创造二次突破/空位接球投窗口，避免持球人在单防墙前死停。
            let waiting_on_screen = ctx.approaching_screener
                && ctx.nearby_screener_xy.is_none()
                && ctx.no_adv_against_wall > 0.10
                && ctx.sc_ds >= 38;
            let safe_frontcourt_swing = !ctx.my_in_backcourt
                && !waiting_on_screen
                && ctx.sc_ds > 45
                && lead_xy[0] * ctx.attack_dir > 0.5
                && min_lane_def >= 1.45
                && pass_dist <= 11.5
                && recent_return_pen == 0.0;
            let epv_continuation = if safe_frontcourt_swing {
                let swing_angle = libm::fabs(lead_xy[1] - ctx.my_xy[1]) > 2.6;
                (0.86
                    + t_open * 0.16
                    + if swing_angle { 0.08 } else { 0.0 }
                    + if ctx.no_adv_against_wall > 0.15 {
                        0.10
                    } else {
                        0.0
                    })
                .min(1.14)
            } else {
                0.0
            };
            let best_j_epv = epv_catch_and_shoot
                .max(epv_closeout_drive)
                .max(epv_roll_or_cut_finish)
                .max(epv_continuation);
            let t_shoot_ev = (p_catch * best_j_epv - recent_return_pen - hot_potato_pen).max(0.05);

            let forward_gain = (lead_xy[0] - ctx.my_xy[0]) * ctx.attack_dir;
            let mut defs_ahead_of_target = 0u8;
            for d_pos in 0..5 {
                let d_slot = ctx.def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if ds.active && (ds.pos_xy[0] - lead_xy[0]) * ctx.attack_dir > 0.5 {
                    defs_ahead_of_target += 1;
                }
            }
            let genuine_transition_ahead = ctx.adv.def_set_index < 0.55
                && defs_ahead_of_target <= 1
                && target_nearest_def > 2.0;
            let safe_outlet_advance = genuine_transition_ahead
                || (ctx.my_in_backcourt && pass_dist <= 8.5 && forward_gain > 2.5);
            let advance_pass_bonus = if safe_outlet_advance
                && forward_gain > 2.5
                && min_lane_def > 1.45
                && target_nearest_def > 1.65
            {
                ((forward_gain / 10.0).clamp(0.0, 1.0) as f32)
                    * (0.20 + coach.pace_bias * 0.12 + ctx.bc_urgency * 0.34 + ctx.pass_attr * 0.08)
            } else {
                0.0
            };
            let lateral_swing = libm::fabs(lead_xy[1] - ctx.my_xy[1]) > 2.8
                && (lead_xy[1] * ctx.my_xy[1] < 0.0 || libm::fabs(lead_xy[1] - ctx.my_xy[1]) > 4.2);
            let reversal_adv_bonus = if !waiting_on_screen
                && ctx.dist_rim > 4.5
                && ctx.dist_rim <= 9.0
                && ctx.no_adv_against_wall > 0.12
                && lead_xy[0] * ctx.attack_dir > 0.5
                && min_lane_def > 1.45
                && recent_return_pen == 0.0
                && (t_open > 0.25 || lateral_swing)
            {
                ctx.no_adv_against_wall
                    * (0.24 + t_open * 0.20 + if lateral_swing { 0.14 } else { 0.0 })
            } else {
                0.0
            };
            let target_role = coach.slot_roles[t_pos];
            let role_pass_bonus = match ctx.my_role {
                // RollBig 外线持球优先手递手/回传主控、射手或高位轴心
                OffensiveRole::RollBig if !ctx.my_in_backcourt && ctx.dist_rim > 5.5 => {
                    if matches!(
                        target_role,
                        OffensiveRole::PrimaryInitiator
                            | OffensiveRole::MovementShooter
                            | OffensiveRole::HighPostHub
                    ) || t_pos == usize::from(coach.preferred_handler_slot)
                    {
                        0.18_f32
                    } else {
                        0.06_f32
                    }
                }
                // HighPostHub 在高位/肘区显著强化对移动射手切出与空切队友的发牌
                OffensiveRole::HighPostHub
                    if !ctx.my_in_backcourt && (3.0..=7.2).contains(&ctx.dist_rim) =>
                {
                    if (target_role == OffensiveRole::MovementShooter && t_open > 0.18)
                        || t_vel_to_rim > 1.2
                        || epv_roll_or_cut_finish >= 0.95
                    {
                        0.16_f32
                    } else if target_role == OffensiveRole::CornerSpacer && t_open > 0.28 {
                        0.08_f32
                    } else {
                        0.0
                    }
                }
                // 主控/副攻强化向空位三分射手的突分
                OffensiveRole::PrimaryInitiator | OffensiveRole::SecondaryCreator
                    if t_is_three
                        && t_open > 0.22
                        && matches!(
                            target_role,
                            OffensiveRole::MovementShooter
                                | OffensiveRole::CornerSpacer
                                | OffensiveRole::PopStretchBig
                        ) =>
                {
                    0.14_f32
                }
                _ => 0.0,
            };
            // 2-on-1 协防压缩收益转移（Drive-and-Kick / Dump-Off）：
            // 持球人吸引双人合围或突破压缩护框后，传向无阻挡的空位射手或篮下切入者直接兑现人数优势
            let help_compression = if ctx.corridor.close_def_count >= 2 {
                1.0_f32
            } else if harness.intent.kind == IntentKind::Drive
                && ctx.dist_rim < 5.8
                && ctx.corridor.paint_rim_protectors >= 1
            {
                0.80_f32
            } else {
                0.0_f32
            };
            let collapse_kick_bonus = if help_compression > 0.0
                && !ctx.my_in_backcourt
                && min_lane_def >= 1.15
                && ((t_is_three && target_nearest_def >= 1.85)
                    || (t_dist_rim < 3.6 && target_nearest_def >= 1.55))
            {
                help_compression * (0.14 + t_open * 0.14)
            } else {
                0.0_f32
            };
            // M10-B: 双向错位喂球——发现低位大个子背打/卡位小个子时，优先送出高价值喂球
            let mut post_mismatch_entry_bonus = 0.0_f32;
            if !ctx.my_in_backcourt
                && t_dist_rim < 4.6
                && min_lane_def > 0.85
                && tr != ROSTER_IDX_NONE
            {
                let mut nearest_d_slot_t = 0xFFu8;
                let mut nearest_d_dist_t = f64::MAX;
                for d_pos in 0..5 {
                    let d_slot = ctx.def_idx * 5 + d_pos;
                    if !belief.actors[d_slot].active {
                        continue;
                    }
                    let dd = libm::hypot(
                        belief.actors[d_slot].pos_xy[0] - lead_xy[0],
                        belief.actors[d_slot].pos_xy[1] - lead_xy[1],
                    );
                    if dd < nearest_d_dist_t {
                        nearest_d_dist_t = dd;
                        nearest_d_slot_t = d_slot as u8;
                    }
                }
                if nearest_d_slot_t != 0xFF && nearest_d_dist_t < 2.2 {
                    let dr_t = self.state.team_states[ctx.def_idx].active_lineup_slots
                        [usize::from(nearest_d_slot_t) % 5];
                    if dr_t != ROSTER_IDX_NONE {
                        let t_snap_m = &self.teams[ctx.off_idx].players[usize::from(tr) % 15];
                        let d_snap_m = &self.teams[ctx.def_idx].players[usize::from(dr_t) % 15];
                        let h_adv_t = ((t_snap_m.physical.height_cm as f32
                            - d_snap_m.physical.height_cm as f32)
                            / 18.0)
                            .clamp(-0.3, 0.5);
                        let s_adv_t = (f32::from(t_snap_m.attributes[AttrIdx::Strength]) / 99.0
                            - f32::from(d_snap_m.attributes[AttrIdx::Strength]) / 99.0)
                            .clamp(-0.3, 0.4);
                        if h_adv_t + s_adv_t > 0.24 {
                            post_mismatch_entry_bonus = 0.16_f32;
                        }
                    }
                }
            }
            // 底角陷阱安全出球奖励：持球人被逼底角时优先出球给非同底角的接应队友
            let corner_outlet_bonus = if !ctx.my_in_backcourt
                && is_in_corner_trap(&self.geom, ctx.my_xy)
                && !is_in_corner_trap(&self.geom, lead_xy)
                && min_lane_def > 1.15
            {
                0.22_f32
            } else {
                0.0
            };
            // 战术概念发起喂球奖励（SplitAction 喂肘区 HighPostHub；PostIso/FourOutOneIn 喂低位大个）
            let concept_entry_bonus =
                if !ctx.my_in_backcourt && min_lane_def > 1.05 && recent_return_pen == 0.0 {
                    match coach.play_concept {
                        PlayConcept::SplitAction
                            if target_role == OffensiveRole::HighPostHub
                                && (3.2..=6.8).contains(&t_dist_rim) =>
                        {
                            0.28_f32
                        }
                        PlayConcept::PostIso | PlayConcept::FourOutOneIn
                            if matches!(
                                target_role,
                                OffensiveRole::RollBig | OffensiveRole::HighPostHub
                            ) && t_dist_rim <= 4.8 =>
                        {
                            0.24_f32
                        }
                        _ => 0.0,
                    }
                } else {
                    0.0
                };
            // 遭遇双人夹击/高延误时优先把球送给罚球线钉子位接应点（短顺下/高位策应 4 打 3 通用解围口袋传球）
            let short_roll_pocket_bonus = if ctx.corridor.close_def_count >= 2
                && !ctx.my_in_backcourt
                && (2.6..=5.4).contains(&t_dist_rim)
                && libm::fabs(lead_xy[1]) < 2.6
                && min_lane_def > 0.85
            {
                0.14_f32
            } else {
                0.0
            };
            let escape_bonus = if ctx.corridor.close_def_count >= 2 {
                0.22
            } else {
                0.0
            } + short_roll_pocket_bonus
                + advance_pass_bonus
                + reversal_adv_bonus
                + role_pass_bonus
                + collapse_kick_bonus
                + concept_entry_bonus
                + corner_outlet_bonus
                + post_mismatch_entry_bonus
                + mem.double_team_freq_ema * 0.06;
            let staleness_pen = (f32::from(ts.staleness_ticks) * 0.03).min(0.30);
            let cand = Affordance {
                kind: IntentKind::Pass,
                target_slot: t_slot as u8,
                target_xy: lead_xy,
                expected_value: t_shoot_ev + escape_bonus,
                spacing_value: t_open * 0.08,
                coach_alignment: coach.spacing_bias * 0.08,
                risk_cost: (tov_cost + staleness_pen).max(0.02),
                commit_ticks: 2,
                abort_mask: abort_flags::ALL_LIVE_EVENTS,
            };
            let score = cand.expected_value + cand.spacing_value - cand.risk_cost;
            if best_passes[0]
                .is_none_or(|b| score > b.expected_value + b.spacing_value - b.risk_cost)
            {
                best_passes[1] = best_passes[0];
                best_passes[0] = Some(cand);
            } else if best_passes[1]
                .is_none_or(|b| score > b.expected_value + b.spacing_value - b.risk_cost)
            {
                best_passes[1] = Some(cand);
            }
        }
        for p in best_passes.into_iter().flatten() {
            out.push(p);
        }
    }

    fn push_on_ball_post_up(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 4. PostUp 机会：近筐/低位且具有身高或力量错位（已收球时不可背打运球）
        if ctx.is_gathered || ctx.dist_rim > 4.5 || ctx.corridor.nearest_def_slot == 0xFF {
            return;
        }
        let dr = self.state.team_states[ctx.def_idx].active_lineup_slots
            [usize::from(ctx.corridor.nearest_def_slot) % 5];
        if dr == ROSTER_IDX_NONE {
            return;
        }
        let harness = &self.player_harnesses[ctx.slot];
        let mem = &harness.memory;
        let coach = &self.coach_intents[ctx.off_idx];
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
                    + if coach.play_concept == PlayConcept::PostIso {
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
        // 5. CallScreen 机会：在半场发起区（6.0..9.5m）依据 PlayConcept 语法呼唤掩护创造优势，随后自然流入 Read & React
        let harness = &self.player_harnesses[ctx.slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[ctx.off_idx];

        let in_init_zone = (6.0..=9.5).contains(&ctx.dist_rim);
        let screen_concept_def_gate = if in_init_zone
            && matches!(
                coach.play_concept,
                PlayConcept::HighPnrSpread | PlayConcept::HornsAction
            ) {
            2.85
        } else {
            2.45
        };
        let break_dx_from_rim = (self.geom.corner_break_dx() - self.geom.rim_offset_m).max(1.25);
        let above_break = (ctx.rim_xy.0 - ctx.my_xy[0]) * ctx.attack_dir >= break_dx_from_rim;
        if ctx.is_gathered
            || !above_break
            || !(4.8..=10.5).contains(&ctx.dist_rim)
            || ctx.corridor.nearest_def_d >= screen_concept_def_gate
            || ctx.three_attr < 0.44
            || (ctx.three_attr < 0.50 && ctx.corridor.nearest_def_d > 1.35)
            || ctx.sc_ds < 38
            || ctx.nearby_screener_xy.is_some()
        {
            return;
        }
        let mut best_screener: Option<(u8, [f64; 2], f32)> = None;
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
            let t_str = f32::from(t_snap.attributes[AttrIdx::Strength]) / 99.0;
            let t_h = t_snap.physical.height_cm as f32;
            let s_pos = belief.actors[t_slot].pos_xy;
            let s_vel = belief.actors[t_slot].vel_xy;
            let td = libm::hypot(s_pos[0] - ctx.my_xy[0], s_pos[1] - ctx.my_xy[1]);
            if td < 7.5 && (t_h >= 200.0 || t_str >= 0.72) {
                let approach_v = if td > 0.25 {
                    (((ctx.my_xy[0] - s_pos[0]) * s_vel[0] + (ctx.my_xy[1] - s_pos[1]) * s_vel[1])
                        / td)
                        .clamp(-1.0, 4.0) as f32
                } else {
                    0.0
                };
                let approach_bonus = (approach_v / 4.0).clamp(0.0, 1.0) * 0.22
                    + ((5.0 - td).max(0.0) as f32 / 5.0) * 0.12;
                let t_role = coach.slot_roles[t_pos];
                let role_scr_bonus = match t_role {
                    OffensiveRole::RollBig | OffensiveRole::PopStretchBig => 0.14_f32,
                    OffensiveRole::HighPostHub => 0.10_f32,
                    _ => 0.0_f32,
                };
                let s_score = t_str * 0.35
                    + ((t_h - 190.0) / 30.0).clamp(0.0, 0.45)
                    + approach_bonus
                    + role_scr_bonus
                    - (td as f32 * 0.04);
                if best_screener.is_none_or(|b| s_score > b.2) {
                    best_screener = Some((t_slot as u8, s_pos, s_score));
                }
            }
        }
        if let Some((s_slot, s_xy, s_score)) = best_screener {
            // 真实挡拆发起 EPV（~0.92–1.04）：低于空位投篮/大空位传球/直杀篮下，等待超 0.8s 平滑衰减
            let pressure_need = ((1.75 - ctx.corridor.nearest_def_d) / 1.2).clamp(0.0, 1.0) as f32;
            let sag_screen_pen =
                ((ctx.corridor.nearest_def_d - 2.15).max(0.0) * 0.25).min(0.45) as f32;
            // 持球人外线投射威胁越高，挡拆惩罚绕下越有效；非射手优先突破/传球而非弧顶空要掩护
            let shoot_screen_delta = ((ctx.three_attr - 0.50) * 0.55).clamp(-0.24, 0.14);
            let screen_wait_s = if harness.intent.kind == IntentKind::CallScreen {
                f32::from(harness.intent.elapsed_ticks) * 0.1
            } else {
                0.0
            };
            // 连续高幅衰减等待成本（上限 1.80）：若掩护迟迟未到，效用平滑跌破传导/保持/突破，自然流回 Read & React 而不死等
            let screen_wait_cost = ((screen_wait_s - 0.8).max(0.0) * 0.55).min(1.80);
            let (concept_screen_ev, concept_screen_align) = if in_init_zone {
                match coach.play_concept {
                    PlayConcept::HornsAction => (0.16_f32, 0.08_f32),
                    PlayConcept::HighPnrSpread => (0.15_f32, 0.07_f32),
                    PlayConcept::SplitAction => (0.02_f32, 0.03_f32),
                    PlayConcept::FourOutOneIn => (0.02_f32, 0.03_f32),
                    PlayConcept::FiveOutMotion => (-0.04_f32, 0.01_f32),
                    PlayConcept::PostIso => (-0.08_f32, 0.0_f32),
                }
            } else {
                (0.0_f32, 0.0_f32)
            };
            let (role_call_ev, role_call_risk) = match ctx.my_role {
                OffensiveRole::PrimaryInitiator => (0.06_f32, 0.0_f32),
                OffensiveRole::SecondaryCreator => (0.04_f32, 0.0_f32),
                OffensiveRole::RollBig | OffensiveRole::CornerSpacer => (0.0_f32, 0.24_f32),
                _ => (0.0_f32, 0.0_f32),
            };
            out.push(Affordance {
                kind: IntentKind::CallScreen,
                target_slot: s_slot,
                target_xy: {
                    let (cx, cy) = ctx.nav_bounds.clamp(
                        ctx.my_xy[0] * 0.8 + s_xy[0] * 0.2,
                        ctx.my_xy[1] * 0.8 + s_xy[1] * 0.2,
                    );
                    [cx, cy]
                },
                expected_value: 0.88
                    + pressure_need * 0.14
                    + s_score.clamp(0.0, 0.9) * 0.10
                    + ctx.no_adv_against_wall * 0.24
                    + if ctx.approaching_screener { 0.18 } else { 0.0 }
                    + concept_screen_ev
                    + role_call_ev
                    - sag_screen_pen
                    + shoot_screen_delta,
                spacing_value: 0.04,
                coach_alignment: coach.screen_bias * 0.08 + concept_screen_align,
                risk_cost: 0.06
                    + role_call_risk
                    + screen_wait_cost
                    + ctx.bc_urgency * 0.90
                    + (ctx.adv.clock_urgency - 0.35).max(0.0) * 0.55,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SCREEN_CONTACT,
            });
        }
    }

    fn push_on_ball_hold(&self, ctx: &OnBallCtx, out: &mut AffordanceSet) {
        // 6. Hold 机会：静止持球读防 或 半场受控运球推进至 PlayConcept 发起弧（绝不复用爆发 Drive）
        //    推进时走 SpeedMode::Jog + PlayerActionState::Dribble，不发 AttackRim / HANDLER_DRIVING，
        //    到达发起弧经 ARRIVED_TARGET 干净中断，进入全新三重威胁读防（CallScreen / Pass / Drive）。
        let harness = &self.player_harnesses[ctx.slot];
        let coach = &self.coach_intents[ctx.off_idx];

        let init_r = (self.geom.three_arc_radius_m + 0.65).clamp(7.2, 8.4);
        let p_self = &self.state.players[usize::from(ctx.roster)];
        let burst_deficit =
            ((p_self.cumulative_stamina - p_self.burst_energy) / 100.0).clamp(0.0, 1.0) as f32;
        let backcourt_recovery_walkup = !ctx.is_gathered
            && ctx.my_in_backcourt
            && self.state.backcourt_8s_timer_ds <= 45
            && ctx.adv.def_set_index > 0.35
            && ctx.corridor.close_def_count == 0;
        let advancing_to_init_zone = backcourt_recovery_walkup
            || (!ctx.is_gathered
                && !ctx.my_in_backcourt
                && ctx.dist_rim > self.geom.three_arc_radius_m + 1.0
                && ctx.adv.def_set_index > 0.55);
        let hold_target_xy = if advancing_to_init_zone {
            let init_x = ctx.rim_xy.0 - ctx.attack_dir * init_r;
            let init_y = match coach.play_concept {
                PlayConcept::HighPnrSpread | PlayConcept::HornsAction => {
                    (ctx.my_xy[1] * 0.35).clamp(-1.6, 1.6)
                }
                PlayConcept::SplitAction => (ctx.my_xy[1] * 0.55).clamp(-2.8, 2.8),
                PlayConcept::FiveOutMotion | PlayConcept::FourOutOneIn | PlayConcept::PostIso => {
                    (ctx.my_xy[1] * 0.65).clamp(-3.2, 3.2)
                }
            };
            let (hx, hy) = ctx.nav_bounds.clamp(init_x, init_y);
            [hx, hy]
        } else {
            ctx.my_xy
        };
        let clock_patience = ((f32::from(ctx.sc_ds) - 50.0) / 190.0).clamp(0.0, 1.0);
        let recovery_bonus = burst_deficit * 0.38 * (1.0 - coach.pace_bias * 0.45);
        let off_score = self.state.team_states[ctx.off_idx].score_on_court;
        let def_score = self.state.team_states[ctx.def_idx].score_on_court;
        let two_for_one_window = (280..=380).contains(&self.state.game_clock_ds)
            && ctx.sc_ds >= 140
            && (self.state.quarter < 4 || off_score <= def_score);
        let leading_bleed_clock = self.state.quarter >= 4
            && self.state.game_clock_ds <= 240
            && off_score >= def_score.saturating_add(3)
            && ctx.sc_ds > 70;
        let clock_situation_hold_delta = if leading_bleed_clock {
            0.18_f32
        } else if two_for_one_window {
            -0.14_f32
        } else {
            0.0
        };
        let hold_ev = clock_situation_hold_delta
            + if advancing_to_init_zone {
                1.08 + ((ctx.dist_rim - init_r) / 4.0).clamp(0.15, 0.75) as f32 * 0.28
                    + recovery_bonus
                    + if backcourt_recovery_walkup {
                        0.16 * (1.0 - coach.pace_bias * 0.5)
                    } else {
                        0.0
                    }
                    - (ctx.adv.clock_urgency - 0.30).max(0.0) * 0.65
            } else {
                0.80 + clock_patience * 0.18
                    + ctx.no_adv_against_wall * 0.20
                    + recovery_bonus * 0.45
                    - (ctx.adv.clock_urgency - 0.20).max(0.0) * 0.72
            };
        let hold_elapsed_s = if harness.intent.kind == IntentKind::Hold {
            f32::from(harness.intent.elapsed_ticks) * 0.1
        } else {
            0.0
        };
        let hold_stagnation_cost = if advancing_to_init_zone {
            0.0
        } else {
            ((hold_elapsed_s - 0.9).max(0.0) * 0.14).min(0.55)
        };
        out.push(Affordance {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            target_xy: hold_target_xy,
            expected_value: hold_ev,
            spacing_value: 0.04,
            coach_alignment: (1.0 - coach.pace_bias) * 0.04,
            risk_cost: 0.04
                + hold_stagnation_cost
                + if ctx.is_gathered { 0.18 } else { 0.0 }
                + f32::from(ctx.corridor.close_def_count.saturating_sub(1)) * 0.26
                + if backcourt_recovery_walkup {
                    0.0
                } else {
                    ctx.bc_urgency * 0.95
                },
            commit_ticks: 4,
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
        });
    }
}
