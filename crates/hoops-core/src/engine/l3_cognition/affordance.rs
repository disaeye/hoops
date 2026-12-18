//! L3 机会识别层（Affordance Extraction）：0 堆分配、固定栈容量、基于个体 `WorldBelief`。
//!
//! 严格遵守公开信息边界：
//! - 只读自身 `PlayerHarness.belief`、`PlayerHarness.memory`、公开球员静态能力与**己方** `CoachIntent`。
//! - 绝不读取对手私有防守方案、对手 `CoachIntent`、或他人的内部 `ActiveIntent`。

use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::defensive_shell::{classify_defensive_shell, ShellRole};
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, PublicCue};
use crate::engine::l4_coach::coach_intent::PlayConcept;

/// 根据接球人速度、切向篮筐分量与公开协同手势，计算物理拦截提前量系数（0-alloc、确定性）。
/// - 静止定点射手（speed < 1.0 m/s）：返回 `0.0`（零过冲，直入投篮口袋）。
/// - 顺下/空切冲筐（`SlipOrRoll` / `CallForBall` / 高速冲筐）：返回 `0.75..=0.82`（行进间喂球）。
/// - 常规横移落位：返回 `0.55`。
#[inline]
pub(in crate::engine::l3_cognition) fn pass_lead_factor(
    receiver_xy: [f64; 2],
    receiver_vel: [f64; 2],
    rim_xy: (f64, f64),
    signal_cue: u8,
) -> f64 {
    let speed = libm::hypot(receiver_vel[0], receiver_vel[1]);
    if speed < 1.0 {
        return 0.0;
    }
    let to_rim_x = rim_xy.0 - receiver_xy[0];
    let to_rim_y = rim_xy.1 - receiver_xy[1];
    let d_rim = libm::hypot(to_rim_x, to_rim_y).max(0.2);
    let vel_to_rim = (receiver_vel[0] * to_rim_x + receiver_vel[1] * to_rim_y) / d_rim;
    let cue = PublicCue::from_u8(signal_cue);
    if cue == PublicCue::SlipOrRoll
        || (cue == PublicCue::CallForBall && vel_to_rim > 1.5)
        || vel_to_rim > 2.4
    {
        0.82
    } else if cue == PublicCue::CallForBall || vel_to_rim > 1.2 {
        0.75
    } else {
        0.55
    }
}
use crate::engine::l1_physics::feasibility;
use crate::engine::l3_cognition::perception::wrap_angle;
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

pub const MAX_AFFORDANCES: usize = 12;

/// 单个敞开的真实篮球机会。
#[derive(Debug, Clone, Copy)]
pub struct Affordance {
    pub kind: IntentKind,
    pub target_slot: u8,
    pub target_xy: [f64; 2],
    /// 预期直接攻防收益（期望得分/减损）
    pub expected_value: f32,
    /// 空间与队友协同价值
    pub spacing_value: f32,
    /// 与己方 CoachIntent 的原则匹配度
    pub coach_alignment: f32,
    /// 失误、犯规、体能与感知不确定性代价
    pub risk_cost: f32,
    /// 推荐承诺维持拍数
    pub commit_ticks: u8,
    /// 前提失效中断掩码
    pub abort_mask: u16,
}

impl Default for Affordance {
    fn default() -> Self {
        Self {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: [0.0, 0.0],
            expected_value: 0.0,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.0,
            commit_ticks: 3,
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
        }
    }
}

/// 固定栈容量机会集（完全 0 堆分配）。
#[derive(Debug, Clone, Copy)]
pub struct AffordanceSet {
    pub items: [Affordance; MAX_AFFORDANCES],
    pub len: usize,
}

impl Default for AffordanceSet {
    fn default() -> Self {
        Self {
            items: [Affordance::default(); MAX_AFFORDANCES],
            len: 0,
        }
    }
}

impl AffordanceSet {
    #[inline]
    pub fn push(&mut self, item: Affordance) {
        if self.len < MAX_AFFORDANCES {
            self.items[self.len] = item;
            self.len += 1;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[Affordance] {
        &self.items[..self.len]
    }
}

impl SimulationEngine {
    /// 为场上槽位 `slot`（`0..10`）从其自身 `WorldBelief`、`GameMemory` 与己方 `CoachIntent`
    /// 提取此刻所有敞开的真实篮球机会。
    pub(in crate::engine) fn extract_affordances(
        &self,
        slot: usize,
        off_idx: usize,
        def_idx: usize,
    ) -> AffordanceSet {
        let mut set = AffordanceSet::default();
        let team_idx = slot / 5;
        let pos_idx = slot % 5;
        let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
        if roster == ROSTER_IDX_NONE {
            return set;
        }
        let is_offense = team_idx == off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);

        if is_offense {
            let is_handler = self.state.ball.owner_slot == Some(slot as u8);
            if is_handler {
                self.extract_on_ball_affordances(
                    slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
                );
            } else {
                self.extract_off_ball_affordances(
                    slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
                );
            }
        } else {
            self.extract_defense_affordances(
                slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
            );
        }
        let safe_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);
        for item in &mut set.items[..set.len] {
            let (cx, cy) = safe_bounds.clamp(item.target_xy[0], item.target_xy[1]);
            item.target_xy = [cx, cy];
        }
        set
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_on_ball_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let mem = &harness.memory;
        let coach = &self.coach_intents[off_idx];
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

        // 仅通过 WorldBelief 寻找最近防守人与方向性护框走廊（Directional Rim-Protection Corridor）
        let to_rim_x_all = rim_xy.0 - my_xy[0];
        let to_rim_y_all = rim_xy.1 - my_xy[1];
        let to_rim_len_all = dist_rim.max(0.15);
        let rim_ux = to_rim_x_all / to_rim_len_all;
        let rim_uy = to_rim_y_all / to_rim_len_all;

        let mut nearest_def_d = 99.0_f64;
        let mut nearest_def_slot = 0xFF_u8;
        let mut nearest_def_xy = [rim_xy.0, rim_xy.1];
        let mut nearest_def_vel = [0.0_f64, 0.0_f64];
        let mut nearest_front_def_d = 99.0_f64;
        let mut shoot_corridor_protectors = 0u8;
        let mut paint_rim_protectors = 0u8;
        let mut corridor_contest = 0.0_f32;
        let mut close_def_count = 0u8;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let dx = ds.pos_xy[0] - my_xy[0];
            let dy = ds.pos_xy[1] - my_xy[1];
            let d = libm::hypot(dx, dy);
            let proj = dx * rim_ux + dy * rim_uy;
            let perp = libm::fabs(dx * rim_uy - dy * rim_ux);
            if d < nearest_def_d {
                nearest_def_d = d;
                nearest_def_slot = d_slot as u8;
                nearest_def_xy = ds.pos_xy;
                nearest_def_vel = ds.vel_xy;
            }
            // 前向有效干扰距离：落后在持球人身后的追防者不产生正面护框压迫
            let front_eff_d = if proj >= -0.15 { d } else { d + 0.95 };
            if front_eff_d < nearest_front_def_d {
                nearest_front_def_d = front_eff_d;
            }
            if d < 1.85 {
                close_def_count += 1;
            }
            let d_rim = libm::hypot(ds.pos_xy[0] - rim_xy.0, ds.pos_xy[1] - rim_xy.1);
            // 1) 即时篮下出手护框走廊：严格位于持球人->篮筐前向走廊或正面贴身垂直封盖范围内
            let corridor_half_w = if dist_rim < 2.6 { 1.30 } else { 1.55 };
            let in_rim_corridor =
                d_rim < 2.8 && proj > 0.05 && proj < dist_rim + 0.55 && perp < corridor_half_w;
            let tight_front_contest = dist_rim < 2.6 && d < 1.30 && proj > -0.05 && perp < 1.00;
            if in_rim_corridor || tight_front_contest {
                shoot_corridor_protectors += 1;
                let prox_c = ((2.20 - d.min(d_rim)) / 1.60).clamp(0.25, 1.0) as f32;
                let lat_c = ((corridor_half_w - perp) / corridor_half_w).clamp(0.25, 1.0) as f32;
                corridor_contest = corridor_contest.max(prox_c * (0.55 + 0.45 * lat_c));
            }
            // 2) 外线突破油漆区护框威慑：已在篮下护框圈（d_rim < 2.8m）或能在突破到达前协防拦截篮筐
            let reachable_rim_help =
                d_rim < 2.8 || (d_rim < 4.2 && proj > -0.2 && (d_rim / 6.5) < (dist_rim / 7.2));
            if reachable_rim_help {
                paint_rim_protectors += 1;
            }
        }

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let mid_attr = f32::from(snap.attributes[AttrIdx::MidRange]) / 99.0;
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
        let def_to_me_x = my_xy[0] - nearest_def_xy[0];
        let def_to_me_y = my_xy[1] - nearest_def_xy[1];
        let def_closing_v = if nearest_def_d > 0.15 {
            ((nearest_def_vel[0] * def_to_me_x + nearest_def_vel[1] * def_to_me_y) / nearest_def_d)
                .max(0.0)
        } else {
            0.0
        };
        let def_action_closeout = nearest_def_slot != 0xFF
            && belief.actors[usize::from(nearest_def_slot)].action_cue
                == PlayerActionState::Closeout as u8;
        let nearest_def_lateral = libm::fabs(
            (nearest_def_xy[0] - my_xy[0]) * rim_uy - (nearest_def_xy[1] - my_xy[1]) * rim_ux,
        );
        let genuine_recovery_closeout = def_action_closeout
            || (def_closing_v > 1.8 && (pass_age <= 12 || nearest_def_lateral > 0.75));
        let closeout_blowby = if dist_rim >= 4.0
            && dist_rim <= self.geom.three_arc_radius_m + 1.2
            && nearest_def_d < 3.8
            && genuine_recovery_closeout
        {
            let v_term = ((def_closing_v - 1.1) / 3.4).clamp(0.0, 1.0) as f32;
            let d_term = ((3.8 - nearest_def_d) / 2.6).clamp(0.25, 1.0) as f32;
            (v_term * d_term + if def_action_closeout { 0.18 } else { 0.0 }).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let draw_foul_attr = f32::from(snap.attributes[AttrIdx::DrawFoul]) / 99.0;

        // 1. Shoot 机会（统一至回合期望得分 EPV 量纲）：计入方向性护框走廊、防守闭合速度、篮下对抗造犯规罚球期望与早攻机会成本
        if !my_in_backcourt && dist_rim <= max_shoot_range {
            let is_rim_finish = dist_rim < 2.50;
            let is_paint_floater = !is_rim_finish && dist_rim < 3.85 && !is_three;
            // 出手风摆窗口（~0.34s）内防守人闭合后的有效干扰距离；篮下终结采用方向性前向距离 + 护框走廊干扰
            let raw_def_d = if is_rim_finish {
                nearest_front_def_d
            } else {
                nearest_def_d
            };
            let eff_def_d = (raw_def_d - def_closing_v * 0.34).max(0.40);
            let base_contest = ((2.35 - eff_def_d) / 1.75).clamp(0.0, 1.0) as f32;
            let contest = if is_rim_finish {
                base_contest.max(corridor_contest)
            } else {
                base_contest
            };
            let base_make = if is_rim_finish {
                0.58 + fin_attr * 0.24 - f32::from(shoot_corridor_protectors).min(2.0) * 0.14
            } else if is_paint_floater {
                0.35 + fin_attr * 0.16 + mid_attr * 0.14
                    - f32::from(shoot_corridor_protectors).min(2.0) * 0.09
            } else if is_three {
                let range_pen =
                    ((dist_rim - (self.geom.three_arc_radius_m + 0.16)).max(0.0) * 0.10) as f32;
                0.192 + three_attr * 0.225 - range_pen
            } else {
                0.25 + mid_attr * 0.21
            };
            let contest_damp = if is_rim_finish {
                0.34
            } else if is_paint_floater {
                0.38
            } else {
                0.50
            };
            let eff_make = (base_make * (1.0 - contest * contest_damp)).clamp(0.05, 0.86);
            let pts = if is_three { 3.0_f32 } else { 2.0_f32 };
            let ft_pct = (0.55 + f32::from(snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38)
                .clamp(0.55, 0.93);
            let shot_foul_p = if is_rim_finish {
                (0.14
                    + f32::from(shoot_corridor_protectors).min(2.0) * 0.07
                    + draw_foul_attr * 0.05)
                    .clamp(0.12, 0.32)
            } else if is_paint_floater {
                (0.10
                    + f32::from(shoot_corridor_protectors).min(2.0) * 0.04
                    + draw_foul_attr * 0.04)
                    .clamp(0.08, 0.22)
            } else {
                0.02
            };
            let p_self = &self.state.players[usize::from(roster)];
            let is_planted_catch = p_self.action_state == PlayerActionState::Catch
                && p_self.action_timer_ds > 0
                && self.state.ball.last_passer_roster_idx.is_some()
                && p_self.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick)
                && u32::from(p_self.action_timer_ds).saturating_add(pass_age) >= 8;
            let is_cs_rhythm = p_self.dribbles_since_catch == 0
                && pass_age <= 10
                && eff_def_d > 1.95
                && def_closing_v < 2.2
                && ((is_three && three_attr >= 0.66) || (is_planted_catch && dist_rim <= 8.0));
            let pullup_tendency_bias = (0.50 - snap.tendencies.drive_vs_pullup as f32) * 0.24
                + (0.50 - snap.tendencies.pass_vs_shoot as f32) * 0.16;
            let cs_bonus = if is_planted_catch && is_cs_rhythm {
                0.22_f32
            } else if is_cs_rhythm {
                0.06_f32
            } else {
                0.0
            };
            let is_airborne_ball =
                p_self.footwork.dribble_status == crate::enums::DribbleStatus::AirborneWithBall;
            let airborne_must_shoot = if is_airborne_ball { 2.5_f32 } else { 0.0 };
            let ev = (1.0 - shot_foul_p) * eff_make * pts
                + shot_foul_p * pts * ft_pct
                + cs_bonus
                + pullup_tendency_bias
                + airborne_must_shoot;
            // 局内记忆适应：若对手防挡拆频繁绕下（opp_pnr_under_ema 高或连被绕下），且自己在外线空位，干拔收益上扬
            let under_adapt = if is_three && eff_def_d > 1.65 {
                mem.opp_pnr_under_ema * 0.24 + (mem.pnr_under_streak.min(4) as f32) * 0.05
            } else {
                0.0
            };
            let rhythm = (mem.own_shot_rhythm_ema - 0.5) * 0.14;
            // 早攻期（剩余进攻时间充裕）放弃回合去早投存在真实继续回合机会成本；无方向性护框干扰的篮下空篮无早攻惩罚
            let open_rim_layup = is_rim_finish && shoot_corridor_protectors == 0;
            let wide_open_cs_three = is_cs_rhythm && eff_def_d > 2.20;
            let wide_open_three = is_three && eff_def_d > 2.35 && three_attr >= 0.72;
            let clock_frac = ((f32::from(sc_ds) - 65.0) / 175.0).clamp(0.0, 1.0);
            let clock_option_cost = if is_airborne_ball || open_rim_layup || wide_open_cs_three {
                0.0
            } else if is_cs_rhythm {
                clock_frac * (0.06 + contest * 0.28)
            } else if wide_open_three {
                clock_frac * 0.12
            } else if is_paint_floater && harness.intent.kind == IntentKind::Drive {
                clock_frac * 0.14
            } else {
                clock_frac
                    * (0.55 + 0.45 * adv.def_set_index)
                    * (0.30
                        + contest * 0.44
                        + if is_three && !is_cs_rhythm { 0.20 } else { 0.0 }
                        + if !is_three && dist_rim >= 3.85 {
                            0.22
                        } else {
                            0.0
                        })
            };
            let closeout_shoot_pen = if is_three {
                closeout_blowby * 0.32
            } else {
                0.0
            };
            let wall_contested_shoot_cost =
                if is_airborne_ball || open_rim_layup || wide_open_cs_three {
                    0.0
                } else {
                    no_adv_against_wall * contest * 0.16
                };
            let shoot_risk = contest * if is_rim_finish { 0.16 } else { 0.30 }
                + wall_contested_shoot_cost
                + closeout_shoot_pen
                + clock_option_cost
                + if dist_rim > self.geom.three_arc_radius_m + 0.96 {
                    0.28
                } else {
                    0.0
                };
            out.push(Affordance {
                kind: IntentKind::Shoot,
                target_slot: nearest_def_slot,
                target_xy: [rim_xy.0, rim_xy.1],
                expected_value: ev
                    + under_adapt
                    + rhythm
                    + urgency * 0.65
                    + if sc_ds <= 35 { 0.20 } else { 0.0 },
                spacing_value: 0.0,
                coach_alignment: if is_three {
                    coach.spacing_bias * 0.08
                } else {
                    coach.paint_attack_bias * 0.08
                },
                risk_cost: shoot_risk,
                commit_ticks: 2,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
        }

        let is_gathered = self.state.players[usize::from(roster)]
            .footwork
            .dribble_status
            == crate::enums::DribbleStatus::Gathered;
        // 检查附近是否有队友正在设掩护（通过公开姿态可见）
        let mut nearby_screener_xy: Option<[f64; 2]> = None;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            if ts.action_cue == PlayerActionState::SetScreen as u8
                && libm::hypot(ts.pos_xy[0] - my_xy[0], ts.pos_xy[1] - my_xy[1]) < 3.2
            {
                nearby_screener_xy = Some(ts.pos_xy);
                break;
            }
        }

        // 2. Drive 机会：全场统一效用模型（后场受 8 秒规则紧迫度自然前推，前场评估攻扑防与突破走廊 ΔT）
        if !is_gathered && dist_rim > 1.65 {
            let def_speed = if nearest_def_slot != 0xFF {
                let dr = self.state.team_states[def_idx].active_lineup_slots
                    [usize::from(nearest_def_slot) % 5];
                if dr != ROSTER_IDX_NONE {
                    f32::from(
                        self.teams[def_idx].players[usize::from(dr) % 15].attributes
                            [AttrIdx::TopSpeed],
                    ) / 99.0
                } else {
                    0.75
                }
            } else {
                0.70
            };
            let to_rim_x = rim_xy.0 - my_xy[0];
            let to_rim_y = rim_xy.1 - my_xy[1];
            let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.1);
            let ux = to_rim_x / to_rim_len;
            let uy = to_rim_y / to_rim_len;
            // 防守人是否偏离球-筐连线，或处于高速扑防失衡态（攻扑防带来巨大 ΔT 突破优势）
            let rel_dx = nearest_def_xy[0] - my_xy[0];
            let rel_dy = nearest_def_xy[1] - my_xy[1];
            let along = rel_dx * ux + rel_dy * uy;
            let lateral = libm::fabs(rel_dx * uy - rel_dy * ux);
            let angle_adv = (if along < 0.2 {
                0.38_f32
            } else {
                (lateral as f32 * 0.28).min(0.35)
            } + closeout_blowby * 0.48)
                .min(0.75);
            let speed_adv = (speed_attr - def_speed) * 0.45 + (handle_attr - 0.68) * 0.20;
            // 选择防守人空虚一侧的突破切入点，且靠近油漆区时直插篮下制造真实身体对抗
            let cross = rel_dx * uy - rel_dy * ux;
            let side_sign = if cross >= 0.0 { 1.0 } else { -1.0 };
            let drive_step = if my_in_backcourt || dist_rim > 11.0 {
                (dist_rim * 0.45).clamp(3.0, 6.0)
            } else {
                (dist_rim * 0.78).clamp(2.2, 5.2)
            };
            let lateral_shift = if dist_rim < 3.8 {
                0.35
            } else if my_in_backcourt {
                0.50
            } else {
                0.68
            };
            let (mut drive_tx, mut drive_ty) = if let Some(sxy) = nearby_screener_xy {
                // 绕掩护肩部切入并立刻拉开与掩护人间距
                let sx_dir = if sxy[1] >= my_xy[1] { 1.0 } else { -1.0 };
                nav_bounds.clamp(sxy[0] + ux * 2.8, sxy[1] + sx_dir * 0.85)
            } else if dist_rim < 3.4 {
                // 已突入油漆区：直杀篮下完成终结或制造真实身体对抗犯规
                nav_bounds.clamp(
                    rim_xy.0 - attack_dir * 0.85,
                    (my_xy[1] * 0.35).clamp(-1.4, 1.4),
                )
            } else {
                nav_bounds.clamp(
                    my_xy[0] + ux * drive_step - uy * side_sign * lateral_shift,
                    my_xy[1] + uy * drive_step + ux * side_sign * lateral_shift,
                )
            };
            // 若突破/推进目标靠近无球队友，略微绕开队友身位（避免持球人主动撞队友）
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                let d_t = libm::hypot(drive_tx - txy[0], drive_ty - txy[1]);
                if d_t < 2.2 && d_t > 0.05 {
                    let push = (2.2 - d_t) * 0.60;
                    (drive_tx, drive_ty) = nav_bounds.clamp(
                        drive_tx + ((drive_tx - txy[0]) / d_t) * push,
                        drive_ty + ((drive_ty - txy[1]) / d_t) * push,
                    );
                }
            }

            // 统计突破前进走廊上的稳定阻挡防守人（正在高速扑防失衡的防守人不计为稳定站位阻挡者）
            let mut path_blockers = 0u8;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                if d_slot as u8 == nearest_def_slot && closeout_blowby >= 0.35 {
                    continue;
                }
                let vx = ds.pos_xy[0] - my_xy[0];
                let vy = ds.pos_xy[1] - my_xy[1];
                let proj = vx * ux + vy * uy;
                let perp = libm::fabs(vx * uy - vy * ux);
                if proj > 0.25 && proj < (dist_rim + 0.4).min(5.2) && perp < 1.15 {
                    path_blockers += 1;
                }
            }
            // 统计外线已拉开的空间接应点（用于评估突破吸引协防后的突分增值）
            let mut spaced_shooters = 0u8;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                if self.geom.is_in_frontcourt_three_range(
                    txy[0],
                    txy[1],
                    attack_dir,
                    self.geom.three_arc_radius_m + 1.56,
                ) && libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]) > 3.5
                {
                    spaced_shooters += 1;
                }
            }
            // 1-Step Bellman 纯物理延续 EPV（与 Shoot / Pass 同量纲，零叠加伪通胀）：
            // 使用可达油漆区护框者 paint_rim_protectors（尊重侧翼护框中锋）与前进走廊阻挡者 path_blockers。
            let dist_factor = (1.0 - ((dist_rim - 2.6).max(0.0) as f32) * 0.068).clamp(0.52, 1.0);
            let p_finish_make = (0.36 + fin_attr * 0.22 + angle_adv * 0.24 + speed_adv * 0.18
                - f32::from(paint_rim_protectors).min(2.0) * 0.12
                - f32::from(path_blockers).min(2.0) * 0.11)
                .clamp(0.14, 0.76);
            let ft_pct = (0.55 + f32::from(snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38)
                .clamp(0.55, 0.93);
            let p_foul = (0.09
                + f32::from(paint_rim_protectors).min(2.0) * 0.04
                + closeout_blowby * 0.06
                + draw_foul_attr * 0.05
                + (strength_attr - 0.65).max(0.0) * 0.04)
                .clamp(0.06, 0.24);
            let drive_tendency_bias = (snap.tendencies.drive_vs_pullup as f32 - 0.50) * 0.22;
            let finish_and_ft_ev = dist_factor
                * ((1.0 - p_foul) * p_finish_make * 2.0 + p_foul * 2.0 * ft_pct)
                + drive_tendency_bias;
            // 仅在突入中近距且外线有拉开射手时计入真实突分延续期权价值，以及掩护/后场8秒推进价值
            let kickout_creation_ev =
                if spaced_shooters >= 1 && dist_rim < 5.5 && paint_rim_protectors >= 1 {
                    0.06_f32
                } else {
                    0.0
                };
            let screen_bonus = if nearby_screener_xy.is_some() {
                0.14_f32
            } else {
                0.0
            };
            let bc_advance_ev = if my_in_backcourt {
                bc_urgency * 0.90 + coach.pace_bias * 0.16
            } else if adv.def_set_index < 0.50 && path_blockers == 0 {
                (1.0 - adv.def_set_index) * 0.22
            } else {
                0.0
            };
            let drive_ev = finish_and_ft_ev + kickout_creation_ev + screen_bonus + bc_advance_ev;

            // 全前场连续物理遏制代价（绝不在 4.0m / 3.2m 内突降为 0）：
            // 由主防人在球-筐轴上的投影 along、横向偏移 lateral、path_blockers 与油漆区护框连续决定。
            let frontcourt_contain = !my_in_backcourt
                && dist_rim <= self.geom.three_arc_radius_m + 2.5
                && nearest_def_d < 2.70
                && along > 0.15
                && lateral < 1.15
                && closeout_blowby < 0.22
                && nearby_screener_xy.is_none();
            let contain_pen = if frontcourt_contain {
                let d_fac = ((2.70 - nearest_def_d) / 1.85).clamp(0.25, 1.0) as f32;
                let align_fac = ((1.15 - lateral) / 1.15).clamp(0.15, 1.0) as f32;
                let iso_relief = (speed_adv.max(0.0) * 0.22).min(0.08);
                (d_fac * align_fac * 0.44 - iso_relief).max(0.0)
            } else {
                0.0
            };
            let squared_up_wall = path_blockers >= 1
                && lateral < 0.85
                && closeout_blowby < 0.25
                && nearby_screener_xy.is_none();
            let p_tov = (0.06
                + (1.0 - handle_attr) * 0.08
                + if squared_up_wall { 0.15 } else { 0.0 }
                + f32::from(close_def_count.saturating_sub(1)) * 0.14)
                .clamp(0.04, 0.46);
            let wall_cost = if !my_in_backcourt && nearby_screener_xy.is_none() {
                no_adv_against_wall * 0.46
                    + if dist_rim > self.geom.three_arc_radius_m + 1.0 && adv.def_set_index > 0.55 {
                        // 面对落位半场防守在 Logo 区禁止直接爆发冲筐（应走受控 Hold 推进至发起弧）
                        0.38
                    } else {
                        0.0
                    }
            } else {
                0.0
            };
            let drive_risk = p_tov * 1.25 + contain_pen + wall_cost;
            out.push(Affordance {
                kind: IntentKind::Drive,
                target_slot: nearest_def_slot,
                target_xy: [drive_tx, drive_ty],
                expected_value: drive_ev + urgency * 0.20,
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

        // 3. Pass 机会：遍历己方队友（基于 WorldBelief，使用物理拦截求解器 + 公开要球/顺下手势评估）
        let pass_skill_f64 = (0.65 * f64::from(snap.attributes[AttrIdx::PassAccuracy])
            + 0.35 * f64::from(snap.attributes[AttrIdx::Strength]))
            / 99.0;
        let pass_speed_mps = 14.0 * (0.88 + 0.24 * pass_skill_f64);
        let mut best_passes: [Option<Affordance>; 2] = [None, None];
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let tr = self.state.team_states[off_idx].active_lineup_slots[t_pos];
            if tr == ROSTER_IDX_NONE {
                continue;
            }
            let t_snap = &self.teams[off_idx].players[usize::from(tr) % 15];
            // 物理拦截提前量求解（静止定点射手零过冲；空切/顺下行进间喂球；出界则平滑回缩或跳过）
            let lead_factor = pass_lead_factor(ts.pos_xy, ts.vel_xy, rim_xy, ts.signal_cue);
            let Some(lead_xy) = feasibility::solve_intercept_xy(
                &self.geom,
                my_xy,
                ts.pos_xy,
                ts.vel_xy,
                pass_speed_mps,
                lead_factor,
            ) else {
                continue;
            };
            let pass_dist = libm::hypot(lead_xy[0] - my_xy[0], lead_xy[1] - my_xy[1]);
            let max_pass_dist = (self.geom.half_length_m * 1.45).max(16.5);
            if pass_dist < 1.6 || pass_dist > max_pass_dist {
                continue;
            }
            // 计算传球走廊最近防守人距离（截断风险）
            let mut min_lane_def = 99.0_f64;
            let mut target_nearest_def = 99.0_f64;
            let inv_pd = 1.0 / pass_dist;
            let pux = (lead_xy[0] - my_xy[0]) * inv_pd;
            let puy = (lead_xy[1] - my_xy[1]) * inv_pd;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let td = libm::hypot(ds.pos_xy[0] - lead_xy[0], ds.pos_xy[1] - lead_xy[1]);
                if td < target_nearest_def {
                    target_nearest_def = td;
                }
                let vx = ds.pos_xy[0] - my_xy[0];
                let vy = ds.pos_xy[1] - my_xy[1];
                let proj = vx * pux + vy * puy;
                if proj > 0.5 && proj < pass_dist - 0.4 {
                    let perp = libm::fabs(vx * puy - vy * pux);
                    if perp < min_lane_def {
                        min_lane_def = perp;
                    }
                }
            }
            let t_dist_rim = libm::hypot(rim_xy.0 - lead_xy[0], rim_xy.1 - lead_xy[1]);
            let pass_three_max = self.geom.three_arc_radius_m + 1.26;
            let extra_look_three_max = self.geom.three_arc_radius_m + 1.16;
            let t_is_three = self.geom.is_in_frontcourt_three_range(
                lead_xy[0],
                lead_xy[1],
                attack_dir,
                pass_three_max,
            );
            // 1-Step Bellman 物理传球 EPV（平滑扑防时间物理，废除 0.86 硬崖与非物理通胀）：
            // EPV_pass(j) = P(catch) * max(EPV_catch_and_shoot(j), EPV_closeout_drive(j), EPV_roll_or_cut_finish(j))
            //               - P(tov) * EPV_opp_transition
            let pass_flight_t = (pass_dist / pass_speed_mps).clamp(0.10, 0.85);
            let closeout_travel = (pass_flight_t - 0.12).max(0.0) * 3.6;
            let expected_catch_def_d = (target_nearest_def - closeout_travel).max(0.45);
            let t_contest = ((2.30 - expected_catch_def_d) / 1.75).clamp(0.0, 1.0) as f32;
            let t_open = ((expected_catch_def_d - 0.85) / 1.85).clamp(0.0, 1.0) as f32;
            let t_three = f32::from(t_snap.attributes[AttrIdx::ThreePoint]) / 99.0;
            let t_mid = f32::from(t_snap.attributes[AttrIdx::MidRange]) / 99.0;
            let t_fin = f32::from(t_snap.attributes[AttrIdx::Layup]) / 99.0;
            let t_speed = f32::from(t_snap.attributes[AttrIdx::TopSpeed]) / 99.0;

            // 1) 接球直接投篮/终结期望（Catch & Shoot / Catch & Finish）
            let epv_catch_and_shoot = if t_dist_rim < 2.65 {
                (0.54 + t_fin * 0.24) * (1.0 - t_contest * 0.40) * 2.0
            } else if t_is_three && t_dist_rim <= pass_three_max {
                (0.215 + t_three * 0.225) * (1.0 - t_contest * 0.46) * 3.0
            } else if t_dist_rim > pass_three_max {
                0.76 + 0.14 * t_open
            } else {
                (0.26 + t_mid * 0.20) * (1.0 - t_contest * 0.44) * 2.0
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
                    * (1.0 - adv.rim_protection_index * 0.28))
                    .min(1.12)
            } else {
                0.0
            };

            // 3) 顺下/空切行进间喂球终结期望（Roll or Cut Finish）：仅凭公开速度与公开手势 SlipOrRoll/CallForBall
            let t_to_rim_x = rim_xy.0 - ts.pos_xy[0];
            let t_to_rim_y = rim_xy.1 - ts.pos_xy[1];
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
            let p_tov = (if min_lane_def < 0.95 {
                0.52 - pass_attr * 0.12
            } else if min_lane_def < 1.55 {
                0.20 - pass_attr * 0.06
            } else if min_lane_def < 2.10 {
                0.06 - pass_attr * 0.02
            } else {
                0.015
            } + (pass_dist as f32 * 0.006).min(0.08))
            .clamp(0.015, 0.65);
            let p_catch = 1.0 - p_tov;
            let epv_opp_transition = 1.25_f32;
            let tov_cost = p_tov * epv_opp_transition;

            let ticks_since_catch = pass_age;
            let recent_return_pen =
                if self.state.ball.last_passer_roster_idx == Some(tr) && ticks_since_catch <= 14 {
                    0.32_f32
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
                if ticks_since_catch < 4 && !genuine_extra_look && close_def_count < 2 {
                    0.12_f32
                } else {
                    0.0
                };

            let best_j_epv = epv_catch_and_shoot
                .max(epv_closeout_drive)
                .max(epv_roll_or_cut_finish);
            let t_shoot_ev = (p_catch * best_j_epv - recent_return_pen - hot_potato_pen).max(0.05);

            let forward_gain = (lead_xy[0] - my_xy[0]) * attack_dir;
            let mut defs_ahead_of_target = 0u8;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if ds.active && (ds.pos_xy[0] - lead_xy[0]) * attack_dir > 0.5 {
                    defs_ahead_of_target += 1;
                }
            }
            let genuine_transition_ahead =
                adv.def_set_index < 0.55 && defs_ahead_of_target <= 1 && target_nearest_def > 2.0;
            let advance_pass_bonus = if (my_in_backcourt || genuine_transition_ahead)
                && forward_gain > 2.5
                && min_lane_def > 1.35
                && target_nearest_def > 1.45
            {
                ((forward_gain / 10.0).clamp(0.0, 1.0) as f32)
                    * (0.28 + coach.pace_bias * 0.16 + bc_urgency * 0.32 + pass_attr * 0.10)
            } else {
                0.0
            };
            let lateral_swing = libm::fabs(lead_xy[1] - my_xy[1]) > 2.4;
            let reversal_adv_bonus = if dist_rim > 4.5
                && dist_rim <= 9.0
                && no_adv_against_wall > 0.12
                && lead_xy[0] * attack_dir > 0.5
                && min_lane_def > 1.45
                && recent_return_pen == 0.0
                && (t_open > 0.20 || lateral_swing)
            {
                no_adv_against_wall
                    * (0.14 + t_open * 0.20 + if lateral_swing { 0.08 } else { 0.0 })
            } else {
                0.0
            };
            let escape_bonus = if close_def_count >= 2 { 0.22 } else { 0.0 }
                + advance_pass_bonus
                + reversal_adv_bonus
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

        // 4. PostUp 机会：近筐/低位且具有身高或力量错位（已收球时不可背打运球）
        if !is_gathered && dist_rim <= 4.5 && nearest_def_slot != 0xFF {
            let dr = self.state.team_states[def_idx].active_lineup_slots
                [usize::from(nearest_def_slot) % 5];
            if dr != ROSTER_IDX_NONE {
                let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
                let h_adv =
                    ((height_cm - (d_snap.physical.height_cm as f32)) / 18.0).clamp(-0.3, 0.5);
                let s_adv = (strength_attr
                    - f32::from(d_snap.attributes[AttrIdx::Strength]) / 99.0)
                    .clamp(-0.3, 0.4);
                if h_adv + s_adv > 0.12 {
                    let switch_punish = mem.opp_pnr_switch_ema * 0.22;
                    let (px, py) = nav_bounds.clamp(
                        my_xy[0] + (rim_xy.0 - my_xy[0]) * 0.35,
                        my_xy[1] + (rim_xy.1 - my_xy[1]) * 0.35,
                    );
                    let post_xy = [px, py];
                    out.push(Affordance {
                        kind: IntentKind::PostUp,
                        target_slot: nearest_def_slot,
                        target_xy: post_xy,
                        expected_value: 0.90 + h_adv * 0.50 + s_adv * 0.40 + switch_punish,
                        spacing_value: 0.05,
                        coach_alignment: coach.paint_attack_bias * 0.12,
                        risk_cost: 0.13 + f32::from(close_def_count.saturating_sub(1)) * 0.22,
                        commit_ticks: 5,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED,
                    });
                }
            }
        }

        // 5. CallScreen 机会：在半场发起区（6.0..9.5m）依据 PlayConcept 语法呼唤掩护创造优势，随后自然流入 Read & React
        let in_init_zone = (6.0..=9.5).contains(&dist_rim);
        let screen_concept_def_gate = if in_init_zone
            && matches!(
                coach.play_concept,
                PlayConcept::HighPnrSpread | PlayConcept::HornsAction
            ) {
            2.85
        } else {
            2.45
        };
        if !is_gathered
            && (4.8..=10.5).contains(&dist_rim)
            && nearest_def_d < screen_concept_def_gate
            && sc_ds > 50
            && nearby_screener_xy.is_none()
        {
            let mut best_screener: Option<(u8, [f64; 2], f32)> = None;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let tr = self.state.team_states[off_idx].active_lineup_slots[t_pos];
                if tr == ROSTER_IDX_NONE {
                    continue;
                }
                let t_snap = &self.teams[off_idx].players[usize::from(tr) % 15];
                let t_str = f32::from(t_snap.attributes[AttrIdx::Strength]) / 99.0;
                let t_h = t_snap.physical.height_cm as f32;
                let s_pos = belief.actors[t_slot].pos_xy;
                let s_vel = belief.actors[t_slot].vel_xy;
                let td = libm::hypot(s_pos[0] - my_xy[0], s_pos[1] - my_xy[1]);
                if td < 7.5 && (t_h >= 200.0 || t_str >= 0.72) {
                    let approach_v = if td > 0.25 {
                        (((my_xy[0] - s_pos[0]) * s_vel[0] + (my_xy[1] - s_pos[1]) * s_vel[1]) / td)
                            .clamp(-1.0, 4.0) as f32
                    } else {
                        0.0
                    };
                    let approach_bonus = (approach_v / 4.0).clamp(0.0, 1.0) * 0.22
                        + ((5.0 - td).max(0.0) as f32 / 5.0) * 0.12;
                    let s_score =
                        t_str * 0.35 + ((t_h - 190.0) / 30.0).clamp(0.0, 0.45) + approach_bonus
                            - (td as f32 * 0.04);
                    if best_screener.is_none_or(|b| s_score > b.2) {
                        best_screener = Some((t_slot as u8, s_pos, s_score));
                    }
                }
            }
            if let Some((s_slot, s_xy, s_score)) = best_screener {
                // 真实挡拆发起 EPV（~0.92–1.04）：低于空位投篮/大空位传球/直杀篮下，等待超 1.2s 平滑衰减
                let pressure_need = ((1.75 - nearest_def_d) / 1.2).clamp(0.0, 1.0) as f32;
                let screen_wait_s = if harness.intent.kind == IntentKind::CallScreen {
                    f32::from(harness.intent.elapsed_ticks) * 0.1
                } else {
                    0.0
                };
                let screen_wait_cost = ((screen_wait_s - 1.2).max(0.0) * 0.22).min(0.55);
                let (concept_screen_ev, concept_screen_align) = if in_init_zone {
                    match coach.play_concept {
                        PlayConcept::HornsAction => (0.16_f32, 0.08_f32),
                        PlayConcept::HighPnrSpread => (0.13_f32, 0.07_f32),
                        PlayConcept::FourOutOneIn => (0.06_f32, 0.04_f32),
                        PlayConcept::FiveOutMotion => (0.02_f32, 0.02_f32),
                    }
                } else {
                    (0.0_f32, 0.0_f32)
                };
                out.push(Affordance {
                    kind: IntentKind::CallScreen,
                    target_slot: s_slot,
                    target_xy: {
                        let (cx, cy) = nav_bounds.clamp(
                            my_xy[0] * 0.8 + s_xy[0] * 0.2,
                            my_xy[1] * 0.8 + s_xy[1] * 0.2,
                        );
                        [cx, cy]
                    },
                    expected_value: 0.80
                        + pressure_need * 0.13
                        + s_score.clamp(0.0, 0.9) * 0.10
                        + no_adv_against_wall * 0.30
                        + concept_screen_ev,
                    spacing_value: 0.04,
                    coach_alignment: coach.screen_bias * 0.08 + concept_screen_align,
                    risk_cost: 0.06
                        + screen_wait_cost
                        + bc_urgency * 0.90
                        + (adv.clock_urgency - 0.35).max(0.0) * 0.55,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SCREEN_CONTACT,
                });
            }
        }

        // 6. Hold 机会：静止持球读防 或 半场受控运球推进至 PlayConcept 发起弧（绝不复用爆发 Drive）
        //    推进时走 SpeedMode::Jog + PlayerActionState::Dribble，不发 AttackRim / HANDLER_DRIVING，
        //    到达发起弧经 ARRIVED_TARGET 干净中断，进入全新三重威胁读防（CallScreen / Pass / Drive）。
        let init_r = (self.geom.three_arc_radius_m + 0.65).clamp(7.2, 8.4);
        let advancing_to_init_zone = !is_gathered
            && !my_in_backcourt
            && dist_rim > self.geom.three_arc_radius_m + 1.0
            && adv.def_set_index > 0.55;
        let hold_target_xy = if advancing_to_init_zone {
            let init_x = rim_xy.0 - attack_dir * init_r;
            let init_y = match coach.play_concept {
                PlayConcept::HighPnrSpread | PlayConcept::HornsAction => {
                    (my_xy[1] * 0.35).clamp(-1.6, 1.6)
                }
                PlayConcept::FiveOutMotion | PlayConcept::FourOutOneIn => {
                    (my_xy[1] * 0.65).clamp(-3.2, 3.2)
                }
            };
            let (hx, hy) = nav_bounds.clamp(init_x, init_y);
            [hx, hy]
        } else {
            my_xy
        };
        let clock_patience = ((f32::from(sc_ds) - 50.0) / 190.0).clamp(0.0, 1.0);
        let hold_ev = if advancing_to_init_zone {
            0.98 + ((dist_rim - init_r) / 4.0).clamp(0.15, 0.70) as f32 * 0.26
                - (adv.clock_urgency - 0.30).max(0.0) * 0.65
        } else {
            0.80 + clock_patience * 0.12 + no_adv_against_wall * 0.16
                - (adv.clock_urgency - 0.20).max(0.0) * 0.72
        };
        let hold_elapsed_s = if harness.intent.kind == IntentKind::Hold {
            f32::from(harness.intent.elapsed_ticks) * 0.1
        } else {
            0.0
        };
        let hold_stagnation_cost = if advancing_to_init_zone {
            0.0
        } else {
            ((hold_elapsed_s - 0.5).max(0.0) * 0.14).min(0.55)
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
                + if is_gathered { 0.18 } else { 0.0 }
                + f32::from(close_def_count.saturating_sub(1)) * 0.26
                + bc_urgency * 0.95,
            commit_ticks: if advancing_to_init_zone { 3 } else { 4 },
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_off_ball_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[off_idx];
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_xy = belief.actors[slot].pos_xy;
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let fin_attr = f32::from(snap.attributes[AttrIdx::Layup]) / 99.0;
        let reb_attr = f32::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0;
        let hustle_attr = f32::from(snap.attributes[AttrIdx::Hustle]) / 99.0;
        let vert_attr = f32::from(snap.attributes[AttrIdx::Vertical]) / 99.0;
        let str_attr = f32::from(snap.attributes[AttrIdx::Strength]) / 99.0;
        let speed_attr = f32::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0;
        let height_cm = snap.physical.height_cm as f32;
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let set_halfcourt = adv.def_set_index * (1.0 - adv.clock_urgency);
        let no_adv_against_wall = set_halfcourt
            * (1.0 - adv.on_ball_advantage)
            * (0.45 + 0.55 * adv.rim_protection_index);

        // 传球飞行中：纯基于 BallBelief 物理射线外推判断己方是否处于来球目标区域，主动迎球（MeetPass）
        if belief.ball.in_flight && !belief.ball.is_shot {
            if let Some((est_slot, raw_meet_xy)) = belief
                .ball
                .estimate_pass_receiver_meet_point(&belief.actors, off_idx)
            {
                if est_slot == slot {
                    let (mx, my) = nav_bounds.clamp(raw_meet_xy[0], raw_meet_xy[1]);
                    out.push(Affordance {
                        kind: IntentKind::Relocate,
                        target_slot: slot as u8,
                        target_xy: [mx, my],
                        expected_value: 2.35,
                        spacing_value: 0.55,
                        coach_alignment: 0.45,
                        risk_cost: 0.02,
                        commit_ticks: 2,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::SHOT_RELEASED,
                    });
                    return;
                }
            }
        }

        // 投篮前摇（GroundPrep/AirRise 公开投篮动作）或球已在投篮飞行中：即刻在 CrashBoard 与 TransitionBack 间博弈
        let mut shooter_slot_opt: Option<usize> = None;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            if matches!(
                PlayerActionState::from_u8(belief.actors[t_slot].action_cue),
                Some(
                    PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                )
            ) {
                shooter_slot_opt = Some(t_slot);
                break;
            }
        }
        let is_rebound_scramble = self.state.game_phase == crate::enums::GamePhase::ReboundScramble;
        if belief.ball.is_shot || is_rebound_scramble || shooter_slot_opt.is_some() {
            let shooter_y = shooter_slot_opt
                .map(|s| belief.actors[s].pos_xy[1])
                .unwrap_or(belief.ball.pos_xy[1]);
            // 长篮板天然偏向投篮弱侧；检查已有多少队友在近框冲板区（纯 WorldBelief 感知），防 5 人堆叠
            let mut mates_near_glass = 0u8;
            let mut weak_side_occupied = false;
            let weak_sign = if shooter_y >= 0.4 {
                -1.0
            } else if shooter_y <= -0.4 || my_xy[1] >= 0.0 {
                1.0
            } else {
                -1.0
            };
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot
                    || Some(t_slot) == shooter_slot_opt
                    || !belief.actors[t_slot].active
                {
                    continue;
                }
                let ts = &belief.actors[t_slot];
                let td_rim = libm::hypot(rim_xy.0 - ts.pos_xy[0], rim_xy.1 - ts.pos_xy[1]);
                let moving_to_rim = ((rim_xy.0 - ts.pos_xy[0]) * ts.vel_xy[0]
                    + (rim_xy.1 - ts.pos_xy[1]) * ts.vel_xy[1])
                    / td_rim.max(0.2)
                    > 1.4;
                if td_rim < 3.6 || (moving_to_rim && td_rim + 0.5 < dist_rim) {
                    mates_near_glass += 1;
                    if ts.pos_xy[1] * weak_sign > 0.2 {
                        weak_side_occupied = true;
                    }
                }
            }
            let crash_side = if weak_side_occupied {
                -weak_sign
            } else {
                weak_sign
            };
            let crash_y = crash_side * 1.55;
            let (crash_x, crash_y) = nav_bounds.clamp(rim_xy.0 - attack_dir * 1.55, crash_y);
            let glass_skill = reb_attr * 0.56 + hustle_attr * 0.24 + vert_attr * 0.20;
            let proximity_bonus = ((7.2 - dist_rim).max(0.0) as f32 / 5.8) * 0.34;
            let crowd_glass_pen = if mates_near_glass >= 2 {
                0.70_f32
            } else if mates_near_glass == 1 && reb_attr < 0.62 {
                0.34_f32
            } else {
                0.0
            };
            let loose_going_oob_off_opp = is_rebound_scramble
                && self
                    .state
                    .ball
                    .last_touched_by_slot
                    .is_some_and(|s| usize::from(s) / 5 != off_idx)
                && !feasibility::is_loose_ball_playable_inbounds(
                    &self.geom,
                    belief.ball.pos_xy,
                    belief.ball.vel_xy,
                    0.45,
                    0.25,
                );
            let crash_ev = if loose_going_oob_off_opp {
                0.05
            } else {
                0.42 + glass_skill * 0.68 + proximity_bonus - crowd_glass_pen
            };
            let back_ev = 0.54
                + (1.0 - reb_attr) * 0.40
                + ((dist_rim - 4.2).max(0.0) as f32 / 5.0).clamp(0.0, 0.36);
            // 连续回防目标生成（零位置号特判）：基于护框/速度属性、当前站位与 WorldBelief 队友排斥
            let blk_attr = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
            let rim_anchor = (blk_attr * 0.55
                + ((height_cm - 190.0) / 30.0).clamp(0.0, 1.0) * 0.45)
                .clamp(0.0, 1.0);
            let raw_back_x =
                -attack_dir * self.geom.half_length_m * (0.06 + 0.34 * f64::from(rim_anchor));
            let mut raw_back_y = my_xy[1] * (0.72 - 0.30 * f64::from(rim_anchor));
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                let dy = raw_back_y - txy[1];
                if libm::fabs(dy) < 3.0 {
                    let push_sign = if dy > 0.05 || (libm::fabs(dy) <= 0.05 && slot > t_slot) {
                        1.0
                    } else {
                        -1.0
                    };
                    raw_back_y += push_sign * (3.0 - libm::fabs(dy)) * 0.55;
                }
            }
            let (back_x, back_y) = nav_bounds.clamp(raw_back_x, raw_back_y);
            out.push(Affordance {
                kind: IntentKind::CrashBoard,
                target_slot: 0xFF,
                target_xy: [crash_x, crash_y],
                expected_value: crash_ev,
                spacing_value: 0.06,
                coach_alignment: coach.paint_attack_bias * 0.14,
                risk_cost: 0.10,
                commit_ticks: 8,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
            out.push(Affordance {
                kind: IntentKind::TransitionBack,
                target_slot: 0xFF,
                target_xy: [back_x, back_y],
                expected_value: back_ev,
                spacing_value: 0.12,
                coach_alignment: (1.0 - coach.paint_attack_bias) * 0.12,
                risk_cost: 0.04,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::ARRIVED_TARGET,
            });
            return;
        }

        // 寻找持球人与自身最近防守人（全部从 WorldBelief 读取）
        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler =
            handler_slot < 10 && handler_slot / 5 == off_idx && belief.actors[handler_slot].active;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };
        let handler_is_driving = has_handler
            && (belief.actors[handler_slot].action_cue == PlayerActionState::Drive as u8
                || belief.actors[handler_slot].signal_cue == PublicCue::AttackRim as u8);

        let mut my_def_d = 99.0_f64;
        let mut my_def_slot = 0xFF_u8;
        let mut my_def_xy = [rim_xy.0, rim_xy.1];
        let mut my_def_facing = 0.0_f64;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
            if d < my_def_d {
                my_def_d = d;
                my_def_slot = d_slot as u8;
                my_def_xy = ds.pos_xy;
                my_def_facing = ds.facing_rad;
            }
        }

        // 检查与最近队友间距（是否拥挤）
        let mut nearest_mate_d = 99.0_f64;
        let mut nearest_mate_xy = [0.0, 0.0];
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let d = libm::hypot(
                belief.actors[t_slot].pos_xy[0] - my_xy[0],
                belief.actors[t_slot].pos_xy[1] - my_xy[1],
            );
            if d < nearest_mate_d {
                nearest_mate_d = d;
                nearest_mate_xy = belief.actors[t_slot].pos_xy;
            }
        }

        // 1. Cut（空切机会）：当防守人转头看球（朝向偏离自己 > 1.32 rad）或过度绕前/失位时自然涌现！
        //    同时通过 WorldBelief 去中心化检测是否已有队友在篮下或正在高速切入通道，避免多人撞车。
        let ang_def_to_me = libm::atan2(my_xy[1] - my_def_xy[1], my_xy[0] - my_def_xy[0]);
        let def_look_away = libm::fabs(wrap_angle(my_def_facing - ang_def_to_me));
        let def_turned_head = def_look_away > 1.32 && my_def_d > 1.45;
        let def_overplaying = my_def_d < 1.55
            && libm::hypot(my_def_xy[0] - rim_xy.0, my_def_xy[1] - rim_xy.1) > dist_rim + 0.25;
        let paint_crowd = (0..5)
            .filter(|&p| {
                let s = off_idx * 5 + p;
                if s == slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                let to_rim_tx = rim_xy.0 - ts.pos_xy[0];
                let to_rim_ty = rim_xy.1 - ts.pos_xy[1];
                let d_now = libm::hypot(to_rim_tx, to_rim_ty);
                let d_fut = libm::hypot(
                    ts.pos_xy[0] + ts.vel_xy[0] * 0.5 - rim_xy.0,
                    ts.pos_xy[1] + ts.vel_xy[1] * 0.5 - rim_xy.1,
                );
                let vel_toward_rim = if d_now > 0.2 {
                    (ts.vel_xy[0] * to_rim_tx + ts.vel_xy[1] * to_rim_ty) / d_now
                } else {
                    0.0
                };
                d_now < 3.6 || d_fut < 3.0 || (d_now < 6.2 && vel_toward_rim > 1.8)
            })
            .count();
        if dist_rim > 2.6
            && dist_rim < 9.5
            && paint_crowd == 0
            && (def_turned_head || def_overplaying)
        {
            let head_bonus = if def_turned_head {
                ((def_look_away - 1.0) as f32 * 0.36).clamp(0.15, 0.55)
            } else {
                0.0
            };
            let backdoor_bonus = if def_overplaying { 0.35_f32 } else { 0.0 };
            let (cut_x, cut_y) = nav_bounds.clamp(
                rim_xy.0 - attack_dir * 1.45,
                (my_xy[1] * 0.22).clamp(-1.8, 1.8),
            );
            let cut_target = [cut_x, cut_y];
            out.push(Affordance {
                kind: IntentKind::Cut,
                target_slot: my_def_slot,
                target_xy: cut_target,
                expected_value: 0.68
                    + fin_attr * 0.26
                    + speed_attr * 0.14
                    + head_bonus
                    + backdoor_bonus
                    + (1.0 - adv.rim_protection_index) * 0.16,
                spacing_value: 0.10,
                coach_alignment: coach.paint_attack_bias * 0.10,
                risk_cost: 0.12,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 2. SetScreen（主动设障）与掩护后自然空间分离（Roll 顺下 / PopOut 外弹，纯物理与感知条件，无硬定时）
        let was_screening = harness.intent.kind == IntentKind::SetScreen;
        let dist_to_handler = libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]);
        let h_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        // 找持球人的最近防守人（从自身 WorldBelief）
        let mut h_def_d = 99.0_f64;
        let mut h_def_xy = handler_xy;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d = libm::hypot(ds.pos_xy[0] - handler_xy[0], ds.pos_xy[1] - handler_xy[1]);
            if d < h_def_d {
                h_def_d = d;
                h_def_xy = ds.pos_xy;
            }
        }
        let is_holding_screen =
            self.state.players[usize::from(roster)].action_state == PlayerActionState::SetScreen;
        let screen_contacted = self.state.play_screen_contact_ds[off_idx] >= 2
            || (is_holding_screen
                && self.state.players[usize::from(roster)].contact_recovery_ticks > 0);
        let handler_used_or_left = (handler_is_driving && dist_to_handler > 1.8)
            || (is_holding_screen && dist_to_handler > 3.2);
        let screen_value_lost =
            !has_handler || (is_holding_screen && (h_dist_rim < 4.5 || h_def_d > 2.35));
        let screen_completed =
            was_screening && (screen_contacted || handler_used_or_left || screen_value_lost);

        // 动态 PopOut 目标点：基于 self.geom.three_arc_radius_m 与球员自身三分射程动态计算
        let pop_r =
            self.geom.three_arc_radius_m + 0.35 + f64::from((three_attr - 0.65).max(0.0)) * 0.65;
        let pop_angle = 0.62_f64; // ~35.5° 翼侧弧线外弹
        let pop_dx = pop_r * libm::cos(pop_angle);
        let pop_dy = (pop_r * libm::sin(pop_angle)).min(nav_bounds.max_y - 0.35);
        let dynamic_pop_target = |side_sign: f64| -> [f64; 2] {
            let (px, py) = nav_bounds.clamp(rim_xy.0 - attack_dir * pop_dx, side_sign * pop_dy);
            [px, py]
        };

        if screen_completed {
            // 掩护接触或持球人绕出后立刻顺下（Roll）或外弹（PopOut）
            if paint_crowd == 0 {
                let roll_y = if my_xy[1] >= 0.0 { 1.35 } else { -1.35 };
                let (rx, ry) = nav_bounds.clamp(rim_xy.0 - attack_dir * 1.65, roll_y);
                let roll_target = [rx, ry];
                out.push(Affordance {
                    kind: IntentKind::Cut,
                    target_slot: 0xFF,
                    target_xy: roll_target,
                    expected_value: 1.18 + fin_attr * 0.28 + (1.0 - three_attr) * 0.18,
                    spacing_value: 0.24,
                    coach_alignment: coach.paint_attack_bias * 0.16,
                    risk_cost: 0.06,
                    commit_ticks: 7,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
            let pref_sign = if my_xy[1] >= 0.0 { 1.0 } else { -1.0 };
            let pref_pop = dynamic_pop_target(pref_sign);
            let alt_pop = dynamic_pop_target(-pref_sign);
            let is_pop_clear = |pt: [f64; 2]| -> bool {
                (0..5).all(|p| {
                    let s = off_idx * 5 + p;
                    s == slot
                        || !belief.actors[s].active
                        || libm::hypot(
                            belief.actors[s].pos_xy[0] - pt[0],
                            belief.actors[s].pos_xy[1] - pt[1],
                        ) > 3.4
                })
            };
            let pop_xy = if is_pop_clear(pref_pop) {
                pref_pop
            } else if is_pop_clear(alt_pop) {
                alt_pop
            } else {
                pref_pop
            };
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: 0xFF,
                target_xy: pop_xy,
                expected_value: 1.06 + three_attr * 0.36,
                spacing_value: 0.26,
                coach_alignment: coach.spacing_bias * 0.18,
                risk_cost: 0.05,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        } else if has_handler && (!handler_is_driving || h_dist_rim > 6.5) {
            // 仅从自身 FOV 有限 WorldBelief 读取持球人公开掩护手势（视野外不泄漏）
            let handler_belief = &belief.actors[handler_slot];
            let handler_calling_screen = handler_belief.signal_cue == PublicCue::CallScreen as u8;
            let called_me_for_screen =
                handler_calling_screen && handler_belief.signal_target_slot == slot as u8;
            let observer_in_frontcourt = my_xy[0] * attack_dir > 0.0;

            // 纯身体与能力属性评估掩护资格与竞争（彻底废除位置编号特判）
            let screener_quality = |s: &crate::config_ir::CompiledPlayerSnapshot| -> f32 {
                let h_term = ((s.physical.height_cm as f32 - 190.0) / 30.0).clamp(0.0, 1.0);
                let w_term = ((s.physical.weight_kg as f32 - 84.0) / 36.0).clamp(0.0, 1.0);
                let str_term = f32::from(s.attributes[AttrIdx::Strength]) / 99.0;
                h_term * 0.40 + w_term * 0.25 + str_term * 0.35
            };
            let my_scr_q = screener_quality(snap);
            let is_good_screener = my_scr_q >= 0.44 || height_cm >= 201.0 || str_attr >= 0.72;
            let my_eta = dist_to_handler / (4.5 + f64::from(speed_attr) * 3.5);
            let max_screen_dist = if handler_calling_screen && observer_in_frontcourt {
                8.8
            } else {
                7.8
            };
            // 去中心化去重：若已有可见队友正在设掩护、正紧贴持球人上提掩护，或更优掩护人到达更快，则抑制重复第二掩护人
            let another_screener = (0..5).any(|p| {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                if ts.action_cue == PlayerActionState::SetScreen as u8 {
                    return true;
                }
                let td_h = libm::hypot(ts.pos_xy[0] - handler_xy[0], ts.pos_xy[1] - handler_xy[1]);
                let approach_v = if td_h > 0.25 {
                    ((handler_xy[0] - ts.pos_xy[0]) * ts.vel_xy[0]
                        + (handler_xy[1] - ts.pos_xy[1]) * ts.vel_xy[1])
                        / td_h
                } else {
                    0.0
                };
                if td_h < 2.6 && approach_v > 1.2 && td_h + 0.4 < dist_to_handler {
                    return true;
                }
                // 若持球人明确点名自己设掩护，不被其他未设掩护的队友仅凭轻微距离优势压制
                if called_me_for_screen {
                    return false;
                }
                // 若持球人明确点名了另一名可见且在合理距离内的队友，优先让被点名者上提设掩护
                if handler_calling_screen
                    && handler_belief.signal_target_slot == s as u8
                    && td_h < max_screen_dist
                {
                    return true;
                }
                let tr = self.state.team_states[off_idx].active_lineup_slots[p];
                if tr == ROSTER_IDX_NONE {
                    return false;
                }
                let t_snap = &self.teams[off_idx].players[usize::from(tr) % 15];
                let t_scr_q = screener_quality(t_snap);
                let t_is_good = t_scr_q >= 0.44
                    || (t_snap.physical.height_cm as f32) >= 201.0
                    || f32::from(t_snap.attributes[AttrIdx::Strength]) / 99.0 >= 0.72;
                if !t_is_good {
                    return false;
                }
                let t_spd = f32::from(t_snap.attributes[AttrIdx::TopSpeed]) / 99.0;
                let t_eta = td_h / (4.5 + f64::from(t_spd) * 3.5);
                t_eta + 0.08 < my_eta
                    || (libm::fabs(t_eta - my_eta) <= 0.08
                        && (t_scr_q > my_scr_q + 0.04
                            || (libm::fabs(f64::from(t_scr_q - my_scr_q)) <= 0.04 && s < slot)))
            });
            let max_h_def_d = if handler_calling_screen && observer_in_frontcourt {
                2.65
            } else {
                2.25
            };
            let eligible_screener =
                is_good_screener || (called_me_for_screen && observer_in_frontcourt);
            if (4.8..=11.5).contains(&h_dist_rim)
                && h_def_d < max_h_def_d
                && self.state.play_screen_contact_ds[off_idx] == 0
                && dist_to_handler > 1.40
                && dist_to_handler < max_screen_dist
                && !another_screener
                && eligible_screener
            {
                // 掩护位置：贴近持球人防守者侧翼卡位（确保真实身体掩护接触，同时避免与持球人身体重叠）
                let side_y = if handler_xy[1] >= 0.0 { -1.0 } else { 1.0 };
                let (mut screen_x, mut screen_y) =
                    nav_bounds.clamp(h_def_xy[0] - attack_dir * 0.15, h_def_xy[1] + side_y * 0.65);
                let s_to_h = libm::hypot(screen_x - handler_xy[0], screen_y - handler_xy[1]);
                if s_to_h < 1.20 && s_to_h > 0.05 {
                    let scale = 1.20 / s_to_h;
                    (screen_x, screen_y) = nav_bounds.clamp(
                        handler_xy[0] + (screen_x - handler_xy[0]) * scale,
                        handler_xy[1] + (screen_y - handler_xy[1]) * scale,
                    );
                }
                let pressure_factor = ((max_h_def_d - h_def_d) / 1.35).clamp(0.0, 1.0) as f32;
                let big_factor = my_scr_q * 0.45;
                let call_screen_ev_boost = if observer_in_frontcourt && called_me_for_screen {
                    0.36_f32
                } else if observer_in_frontcourt && handler_calling_screen {
                    0.22_f32
                } else {
                    0.0
                };
                let call_screen_align_boost = if observer_in_frontcourt && handler_calling_screen {
                    0.08_f32
                } else {
                    0.0
                };
                out.push(Affordance {
                    kind: IntentKind::SetScreen,
                    target_slot: handler_slot as u8,
                    target_xy: [screen_x, screen_y],
                    expected_value: 0.92
                        + pressure_factor * 0.48
                        + big_factor
                        + call_screen_ev_boost
                        + no_adv_against_wall * 0.18,
                    spacing_value: 0.12,
                    coach_alignment: coach.screen_bias * 0.22 + call_screen_align_boost,
                    risk_cost: 0.08
                        + (dist_to_handler as f32 * 0.024)
                        + (adv.clock_urgency - 0.45).max(0.0) * 0.40,
                    commit_ticks: 7,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::SCREEN_CONTACT,
                });
            }
        }

        // 3. PopOut（非掩护态的内线外弹接球机会）
        if !screen_completed && dist_rim < 5.5 && three_attr >= 0.70 {
            let pref_sign = if my_xy[1] >= 0.0 { 1.0 } else { -1.0 };
            let pref_pop = dynamic_pop_target(pref_sign);
            let alt_pop = dynamic_pop_target(-pref_sign);
            let is_pop_clear = |pt: [f64; 2]| -> bool {
                (0..5).all(|p| {
                    let s = off_idx * 5 + p;
                    s == slot
                        || !belief.actors[s].active
                        || libm::hypot(
                            belief.actors[s].pos_xy[0] - pt[0],
                            belief.actors[s].pos_xy[1] - pt[1],
                        ) > 3.8
                })
            };
            let chosen_pop = if is_pop_clear(pref_pop) {
                Some(pref_pop)
            } else if is_pop_clear(alt_pop) {
                Some(alt_pop)
            } else {
                None
            };
            if let Some(pop_xy) = chosen_pop {
                out.push(Affordance {
                    kind: IntentKind::PopOut,
                    target_slot: 0xFF,
                    target_xy: pop_xy,
                    expected_value: 0.56 + three_attr * 0.28,
                    spacing_value: 0.18,
                    coach_alignment: coach.spacing_bias * 0.16,
                    risk_cost: 0.06,
                    commit_ticks: 6,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
        }

        // 4. 连续空间势场（替代 7 点离散撞车）：
        //    结合“队友强烈排斥(<3.6m) + 路径防穿插 + 突破走廊让道 + 防守空位 + 传球视线 + 己方 CoachIntent”做连续局部/全场优选。
        let h_to_rim_x = rim_xy.0 - handler_xy[0];
        let h_to_rim_y = rim_xy.1 - handler_xy[1];
        let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
        let h_ux = h_to_rim_x / h_to_rim_len;
        let h_uy = h_to_rim_y / h_to_rim_len;

        let in_drive_corridor = |pt: [f64; 2]| -> bool {
            if !handler_is_driving {
                return false;
            }
            let vx = pt[0] - handler_xy[0];
            let vy = pt[1] - handler_xy[1];
            let proj = vx * h_ux + vy * h_uy;
            let perp = libm::fabs(vx * h_uy - vy * h_ux);
            proj > -0.4 && proj < h_to_rim_len + 0.6 && perp < 2.35
        };

        let eval_spot_potential = |cand_xy: [f64; 2], check_path_and_claim: bool| -> (f32, f64) {
            let my_d_to_spot = libm::hypot(cand_xy[0] - my_xy[0], cand_xy[1] - my_xy[1]);
            let mut min_m = 99.0_f64;
            let mut claimed_pen = 0.0_f32;
            let mut path_cross_pen = 0.0_f32;
            let move_ux = if my_d_to_spot > 0.2 {
                (cand_xy[0] - my_xy[0]) / my_d_to_spot
            } else {
                0.0
            };
            let move_uy = if my_d_to_spot > 0.2 {
                (cand_xy[1] - my_xy[1]) / my_d_to_spot
            } else {
                0.0
            };

            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let ts = &belief.actors[t_slot];
                let d_now = libm::hypot(ts.pos_xy[0] - cand_xy[0], ts.pos_xy[1] - cand_xy[1]);
                let fut_x = ts.pos_xy[0] + ts.vel_xy[0] * 0.55;
                let fut_y = ts.pos_xy[1] + ts.vel_xy[1] * 0.55;
                let d_fut = libm::hypot(fut_x - cand_xy[0], fut_y - cand_xy[1]);
                let d_eff = d_now.min(d_fut);
                if d_eff < min_m {
                    min_m = d_eff;
                }
                // 空间归属对称破缺（近距强归属 + 远距相对到达距离/ETA 平滑破缺，避免多名后场无球队友扎堆同一点）
                if check_path_and_claim {
                    if d_eff < 4.8 {
                        if d_eff + 0.45 < my_d_to_spot {
                            claimed_pen = claimed_pen.max(0.80);
                        } else if libm::fabs(d_eff - my_d_to_spot) <= 0.45 && t_slot < slot {
                            claimed_pen = claimed_pen.max(0.62);
                        }
                    } else if my_d_to_spot > 4.8 {
                        if d_eff + 0.60 < my_d_to_spot {
                            let rel_pen = (((my_d_to_spot - d_eff) / 3.5).clamp(0.18, 0.55)) as f32;
                            claimed_pen = claimed_pen.max(rel_pen);
                        } else if libm::fabs(d_eff - my_d_to_spot) <= 0.60 && t_slot < slot {
                            claimed_pen = claimed_pen.max(0.38);
                        }
                    }
                }
                // 路径防穿插：移动线段若穿过任意队友 < 2.25m 气泡，重罚以彻底杜绝无球跑位穿人拥挤
                if check_path_and_claim && my_d_to_spot > 1.2 {
                    let vx = ts.pos_xy[0] - my_xy[0];
                    let vy = ts.pos_xy[1] - my_xy[1];
                    let proj = vx * move_ux + vy * move_uy;
                    if proj > 0.3 && proj < my_d_to_spot - 0.3 {
                        let perp = libm::fabs(vx * move_uy - vy * move_ux);
                        if perp < 2.25 {
                            path_cross_pen =
                                path_cross_pen.max(((2.25 - perp) as f32 * 0.65).min(1.10));
                        }
                    }
                }
            }
            let crowd_pen = if min_m < 3.8 {
                let x = ((3.8 - min_m) / 1.8) as f32;
                (x * x * 1.45).min(2.40)
            } else {
                0.0
            };
            let drive_corridor_pen = if in_drive_corridor(cand_xy) {
                1.15_f32
            } else {
                0.0
            };

            // 与最近防守人的空位程度
            let mut min_def_at_spot = 99.0_f64;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if ds.active {
                    let dd = libm::hypot(ds.pos_xy[0] - cand_xy[0], ds.pos_xy[1] - cand_xy[1]);
                    if dd < min_def_at_spot {
                        min_def_at_spot = dd;
                    }
                }
            }
            let open_bonus = (((min_def_at_spot - 1.1) / 2.2).clamp(0.0, 1.0) as f32) * 0.22;

            let c_dist_rim = libm::hypot(rim_xy.0 - cand_xy[0], rim_xy.1 - cand_xy[1]);
            let c_in_backcourt = cand_xy[0] * attack_dir <= 0.5;
            let c_max_3 = (self.geom.three_arc_radius_m + 1.45).max(8.4);
            let c_is_three = self
                .geom
                .is_in_frontcourt_three_range(cand_xy[0], cand_xy[1], attack_dir, c_max_3);
            let is_big_frame = height_cm >= 201.0 || str_attr >= 0.72;
            let elbow_x = rim_xy.0
                - attack_dir * (self.geom.paint_length_m - self.geom.rim_offset_m + 0.35).max(3.8);
            let elbow_y = (self.geom.paint_width_m * 0.5 + 0.25).min(nav_bounds.max_y - 0.5);
            let corner_y_ref = (self.geom.corner_three_dist_m + 0.28).min(nav_bounds.max_y);
            let at_elbow =
                libm::hypot(cand_xy[0] - elbow_x, libm::fabs(cand_xy[1]) - elbow_y) < 1.35;
            let at_corner = c_is_three && libm::fabs(cand_xy[1]) > corner_y_ref - 1.35;
            let at_dunker = c_dist_rim < self.geom.restricted_area_radius_m + 1.55
                && libm::fabs(cand_xy[1]) > 1.1;
            let concept_fit = if c_in_backcourt {
                0.0_f32
            } else {
                match coach.play_concept {
                    PlayConcept::FiveOutMotion => {
                        if c_is_three {
                            0.10
                        } else if c_dist_rim < 3.4 && three_attr >= 0.55 {
                            -0.12
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::HighPnrSpread => {
                        if (is_big_frame
                            && (5.2..=8.2).contains(&c_dist_rim)
                            && libm::fabs(cand_xy[1]) < 3.0)
                            || (!is_big_frame && at_corner)
                        {
                            0.10
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::HornsAction => {
                        if is_big_frame && at_elbow {
                            0.18
                        } else if !is_big_frame && at_corner {
                            0.12
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::FourOutOneIn => {
                        if three_attr < 0.64 && at_dunker {
                            0.16
                        } else if three_attr >= 0.64 && c_is_three {
                            0.10
                        } else {
                            0.0
                        }
                    }
                }
            };
            let role_fit = if c_in_backcourt {
                // 后场位置不具备有效进攻威胁，原地驻守价值严格偏低
                -0.65 - ((c_dist_rim - c_max_3).max(0.0) as f32 * 0.025).min(0.40)
            } else if c_is_three {
                0.24 + three_attr * 0.28 + coach.spacing_bias * 0.08 + concept_fit
            } else if c_dist_rim < self.geom.restricted_area_radius_m + 1.45 && three_attr < 0.64 {
                0.30 + coach.paint_attack_bias * 0.10 + concept_fit
            } else {
                0.02 + concept_fit
            };
            let d_handler = libm::hypot(handler_xy[0] - cand_xy[0], handler_xy[1] - cand_xy[1]);
            let pass_window = if d_handler > 3.6 && d_handler < 11.8 {
                0.14_f32
            } else if d_handler < 2.6 {
                -0.42_f32
            } else {
                -0.14_f32
            };
            (
                role_fit + open_bonus + pass_window
                    - crowd_pen
                    - claimed_pen
                    - path_cross_pen
                    - drive_corridor_pen,
                min_m,
            )
        };

        let (cur_spot_val, cur_min_mate) = eval_spot_potential(my_xy, false);
        let my_in_backcourt = my_xy[0] * attack_dir <= 0.5;
        let cur_in_drive_lane = in_drive_corridor(my_xy);
        let need_separate = cur_min_mate < 3.15;
        let in_bad_midrange = !my_in_backcourt
            && dist_rim > 2.6
            && dist_rim < (self.geom.three_arc_radius_m - 0.55)
            && three_attr >= 0.66;

        // 连续空间场候选采样（0 堆分配、0 硬编码锚点表、天然兼容 NBA 与 FIBA）
        let away_dx = my_xy[0] - nearest_mate_xy[0];
        let away_dy = my_xy[1] - nearest_mate_xy[1];
        let away_len = libm::hypot(away_dx, away_dy).max(0.05);
        let (aux, auy) = if nearest_mate_d < 90.0 {
            (away_dx / away_len, away_dy / away_len)
        } else {
            (0.0, if my_xy[1] >= 0.0 { 1.0 } else { -1.0 })
        };
        let clamp_fc = |x: f64, y: f64| -> [f64; 2] {
            let (cx, cy) = nav_bounds.clamp(x, y);
            let x_fc = if attack_dir > 0.0 {
                cx.max(1.0)
            } else {
                cx.min(-1.0)
            };
            [x_fc, cy]
        };
        let sample_arc = |radius: f64, theta_rad: f64| -> [f64; 2] {
            clamp_fc(
                rim_xy.0 - attack_dir * radius * libm::cos(theta_rad),
                radius * libm::sin(theta_rad),
            )
        };
        let arc_r =
            self.geom.three_arc_radius_m + 0.42 + f64::from((three_attr - 0.72).max(0.0)) * 0.45;
        let corner_y = (self.geom.corner_three_dist_m + 0.28).min(nav_bounds.max_y);
        let corner_dx = (self.geom.corner_break_dx() - self.geom.rim_offset_m).clamp(0.8, 2.2);
        let dunk_dx = (self.geom.restricted_area_radius_m + 0.35).max(1.55);
        let dunk_y = (self.geom.paint_width_m * 0.5 + 0.25).min(nav_bounds.max_y - 0.5);
        let elbow_dx = (self.geom.paint_length_m - self.geom.rim_offset_m + 0.35).max(3.8);
        let same_side = if my_xy[1] >= 0.0 { 1.0 } else { -1.0 };

        let candidate_spots: [[f64; 2]; 20] = [
            // 14 个基于 self.geom 与球员射程动态派生的极坐标弧线/底角/肘区/扣篮点采样
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, corner_y),
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, -corner_y),
            sample_arc(arc_r, 1.18),
            sample_arc(arc_r, -1.18),
            sample_arc(arc_r, 0.78),
            sample_arc(arc_r, -0.78),
            sample_arc(arc_r, 0.40),
            sample_arc(arc_r, -0.40),
            sample_arc(arc_r, 0.0),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, -dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, -dunk_y),
            sample_arc(arc_r * 0.96, same_side * 1.02),
            // 6 个连续局部梯度/侧滑逃逸点（就近拉开，避免横穿球场）
            clamp_fc(my_xy[0] + aux * 2.2, my_xy[1] + auy * 2.2),
            clamp_fc(my_xy[0] + aux * 3.2, my_xy[1] + auy * 3.2),
            clamp_fc(my_xy[0] - auy * 2.4, my_xy[1] + aux * 2.4),
            clamp_fc(my_xy[0] + auy * 2.4, my_xy[1] - aux * 2.4),
            clamp_fc(my_xy[0] - h_uy * 2.6, my_xy[1] + h_ux * 2.6),
            clamp_fc(my_xy[0] + h_uy * 2.6, my_xy[1] - h_ux * 2.6),
        ];
        let mut best_spot = candidate_spots[0];
        let mut best_spot_val = f32::NEG_INFINITY;
        let move_rate = if my_in_backcourt {
            0.015_f32
        } else {
            0.055_f32
        };
        let move_cap = if my_in_backcourt { 0.42_f32 } else { 0.48_f32 };
        let lateral_rate = if my_in_backcourt {
            0.042_f32
        } else {
            0.015_f32
        };
        for &c_xy in &candidate_spots {
            let (val, _) = eval_spot_potential(c_xy, true);
            let move_cost = (libm::hypot(c_xy[0] - my_xy[0], c_xy[1] - my_xy[1]) as f32
                * move_rate)
                .min(move_cap);
            let lateral_corridor_cost = libm::fabs(c_xy[1] - my_xy[1]) as f32 * lateral_rate;
            let net = val - move_cost - lateral_corridor_cost;
            if net > best_spot_val {
                best_spot_val = net;
                best_spot = c_xy;
            }
        }
        // 对最优候选点再做一步连续排斥微调，确保远离任意 < 3.4m 队友
        let mut rep_x = 0.0_f64;
        let mut rep_y = 0.0_f64;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let dx = best_spot[0] - ts.pos_xy[0];
            let dy = best_spot[1] - ts.pos_xy[1];
            let d = libm::hypot(dx, dy);
            if d < 3.4 {
                let (ux, uy) = if d > 0.08 {
                    (dx / d, dy / d)
                } else {
                    (0.0, if slot > t_slot { 1.0 } else { -1.0 })
                };
                let push = (3.4 - d) * 0.85;
                rep_x += ux * push;
                rep_y += uy * push;
            }
        }
        if libm::hypot(rep_x, rep_y) > 0.05 {
            best_spot = clamp_fc(best_spot[0] + rep_x, best_spot[1] + rep_y);
        }

        if my_in_backcourt
            || need_separate
            || cur_in_drive_lane
            || in_bad_midrange
            || best_spot_val > cur_spot_val + 0.34
        {
            let urgency_reloc = if cur_min_mate < 2.25 {
                0.92_f32
            } else if my_in_backcourt {
                0.68_f32
            } else if cur_min_mate < 2.75 || cur_in_drive_lane {
                0.62_f32
            } else if need_separate {
                0.38_f32
            } else {
                0.14_f32
            };
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: best_spot,
                expected_value: 0.62 + urgency_reloc + best_spot_val.clamp(-0.20, 0.50),
                spacing_value: 0.24,
                coach_alignment: coach.spacing_bias * 0.14,
                risk_cost: 0.04,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 5. HoldSpace（稳脚拉开牵制）：间距健康 (>= 3.15m) 且不在突破走廊内时稳稳站住（0 摆动！）；拥挤时立刻让位
        let good_spot = !my_in_backcourt
            && !need_separate
            && !cur_in_drive_lane
            && !in_bad_midrange
            && (self.geom.is_in_frontcourt_three_range(
                my_xy[0],
                my_xy[1],
                attack_dir,
                (self.geom.three_arc_radius_m + 1.55).max(8.6),
            ) || dist_rim < 2.8);
        let backcourt_stall_pen = if my_in_backcourt { 0.52_f32 } else { 0.0 };
        let severe_crowd_pen = if cur_min_mate < 2.25 {
            1.65_f32
        } else if cur_min_mate < 2.75 || cur_in_drive_lane {
            ((2.75 - cur_min_mate.min(2.75)) as f32 * 0.85 + 0.65).min(1.45)
        } else if need_separate {
            0.34
        } else {
            0.01
        } + backcourt_stall_pen;
        out.push(Affordance {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: my_xy,
            expected_value: (0.78
                + cur_spot_val.clamp(-0.60, 0.45)
                + if good_spot { 0.24 } else { 0.0 })
            .max(0.10),
            spacing_value: if good_spot { 0.26 } else { 0.06 },
            coach_alignment: coach.spacing_bias * 0.10,
            risk_cost: severe_crowd_pen,
            commit_ticks: 7,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::SHOT_RELEASED
                | abort_flags::HANDLER_DRIVING,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_defense_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let mem = &harness.memory;
        let coach = &self.coach_intents[def_idx];
        let pos_idx = slot % 5;
        let snap = &self.teams[def_idx].players[usize::from(roster) % 15];
        let my_xy = belief.actors[slot].pos_xy;

        let nav_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);
        // 投篮在空中或篮板/自由球争抢期：卡位 BoxOut（兼顾 NBA 防守三秒 tap-out）
        if belief.ball.is_shot || self.state.game_phase == crate::enums::GamePhase::ReboundScramble
        {
            let my_off_pos =
                usize::from(self.state.defense_plans[def_idx].matchups()[pos_idx]).min(4);
            let my_off_slot = off_idx * 5 + my_off_pos;
            let off_xy = if belief.actors[my_off_slot].active {
                belief.actors[my_off_slot].pos_xy
            } else {
                [rim_xy.0 - attack_dir * 2.0, 0.0]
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
                target_slot: my_off_slot as u8,
                target_xy: box_xy,
                expected_value: 1.05,
                spacing_value: 0.10,
                coach_alignment: coach.rim_protect_priority * 0.12,
                risk_cost: if self.ruleset.clocks.defensive_3sec_enabled
                    && belief.ball.is_shot
                    && own_paint_ds_box >= 18
                {
                    0.85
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
                let clear_y = self.geom.paint_width_m * 0.5 + 1.25 + 0.70;
                let side_y = if my_xy[1] >= 0.0 { clear_y } else { -clear_y };
                let out_x =
                    attack_dir * (self.geom.half_length_m - self.geom.paint_length_m - 2.00);
                let (tx, ty) = if libm::fabs(side_y - my_xy[1]) <= libm::fabs(out_x - my_xy[0]) {
                    nav_bounds.clamp(my_xy[0], side_y)
                } else {
                    nav_bounds.clamp(out_x, my_xy[1])
                };
                let tap_xy = [tx, ty];
                out.push(Affordance {
                    kind: IntentKind::StuntRecover,
                    target_slot: 0xFF,
                    target_xy: tap_xy,
                    expected_value: 1.45,
                    spacing_value: 0.10,
                    coach_alignment: 0.08,
                    risk_cost: 0.02,
                    commit_ticks: 2,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
            return;
        }

        // 自身 NBA 防守三秒退防意识：油漆区计时 >= 1.2s 时主动提出最近点 tap-out 选项重置计时
        let own_paint_ds_early = self.state.players[usize::from(roster)].paint_timer_ds;
        if self.ruleset.clocks.defensive_3sec_enabled && own_paint_ds_early >= 12 {
            let clear_y = self.geom.paint_width_m * 0.5 + 1.25 + 0.70;
            let side_y = if my_xy[1] >= 0.0 { clear_y } else { -clear_y };
            let out_x = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m - 2.00);
            let d_side = libm::fabs(side_y - my_xy[1]);
            let d_front = libm::fabs(out_x - my_xy[0]);
            let (tx, ty) = if d_side <= d_front {
                nav_bounds.clamp(my_xy[0], side_y)
            } else {
                nav_bounds.clamp(out_x, my_xy[1])
            };
            let tap_xy = [tx, ty];
            out.push(Affordance {
                kind: IntentKind::StuntRecover,
                target_slot: 0xFF,
                target_xy: tap_xy,
                expected_value: 1.38 + (f32::from(own_paint_ds_early) - 12.0) * 0.10,
                spacing_value: 0.10,
                coach_alignment: 0.08,
                risk_cost: 0.02,
                commit_ticks: 2,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 读取己方基础对位槽位（仅读己方 defense_plans[def_idx]，绝不读对手）
        let my_off_pos = usize::from(self.state.defense_plans[def_idx].matchups()[pos_idx]).min(4);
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
        let my_off_hot = mem.shooter_hot_ema[my_off_pos];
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

        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler =
            handler_slot < 10 && handler_slot / 5 == off_idx && belief.actors[handler_slot].active;
        let is_on_ball = has_handler && handler_slot == my_off_slot;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };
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
        let handler_is_shooting = has_handler
            && matches!(
                PlayerActionState::from_u8(belief.actors[handler_slot].action_cue),
                Some(
                    PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                )
            );

        // 1. ContestShot：感知到对位进攻人（或近距离持球人）正在投篮
        let my_off_shooting = my_off_belief.active
            && matches!(
                PlayerActionState::from_u8(my_off_belief.action_cue),
                Some(
                    PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                )
            );
        if my_off_shooting || (is_on_ball && handler_is_shooting) {
            let d = libm::hypot(my_off_xy[0] - my_xy[0], my_off_xy[1] - my_xy[1]);
            if d < 3.5 {
                let dx = my_xy[0] - my_off_xy[0];
                let dy = my_xy[1] - my_off_xy[1];
                let inv = 1.0 / d.max(0.1);
                let def_spd =
                    libm::hypot(belief.actors[slot].vel_xy[0], belief.actors[slot].vel_xy[1]);
                let contest_r = if def_spd > 0.5 || d > 0.90 {
                    (d * 0.45).min(0.85)
                } else {
                    0.85
                };
                let (cx, cy) = nav_bounds.clamp(
                    my_off_xy[0] + dx * inv * contest_r,
                    my_off_xy[1] + dy * inv * contest_r,
                );
                let contest_xy = [cx, cy];
                out.push(Affordance {
                    kind: IntentKind::ContestShot,
                    target_slot: my_off_slot as u8,
                    target_xy: contest_xy,
                    expected_value: 1.25 - mem.foul_trouble_caution * 0.25,
                    spacing_value: 0.10,
                    coach_alignment: coach.perimeter_pressure * 0.15,
                    risk_cost: mem.foul_trouble_caution * 0.22,
                    commit_ticks: 3,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::SHOT_RELEASED,
                });
            }
        }

        // 去中心化动态防守壳层分类（纯基于 WorldBelief、CourtGeometry 与己方 matchups，0-alloc、Home/Away 对称）
        let shell = classify_defensive_shell(
            belief,
            &self.geom,
            slot,
            off_idx,
            def_idx,
            rim_xy,
            attack_dir,
            &self.state.defense_plans[def_idx].matchups(),
            handler_xy,
            has_handler,
            handler_slot,
            handler_is_driving,
            any_roller_visible,
        );

        // 1b. 己方开启战术故意犯规模式时，对位防守人（或 HackTarget 对位人）全力冲向目标实施战术犯规
        if self.state.team_states[def_idx].intentional_foul_mode && has_handler {
            let hack_pos = self.hack_target_slot(def_idx, self.teams[off_idx].team_id.as_str());
            let target_off_slot = hack_pos.map(|p| off_idx * 5 + p).unwrap_or(handler_slot);
            if my_off_slot == target_off_slot
                && target_off_slot < 10
                && belief.actors[target_off_slot].active
            {
                let raw_txy = belief.actors[target_off_slot].pos_xy;
                let dx = raw_txy[0] - my_xy[0];
                let dy = raw_txy[1] - my_xy[1];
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
                    expected_value: 2.40,
                    spacing_value: 0.10,
                    coach_alignment: 0.60,
                    risk_cost: 0.01,
                    commit_ticks: 2,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                });
            }
        }

        // 2. 传球飞行中：纯基于 WorldBelief 将可见进攻球员投影到球速射线，锁定真实目标接球人；
        //    仅当该射线投影接球人确实无人看守（无其他防守人在 1.8m 内）且本防守人是负责响应者时触发 RotateCloseout。
        if belief.ball.in_flight && !belief.ball.is_shot {
            let bpos = belief.ball.pos_xy;
            let bvel = belief.ball.vel_xy;
            let bspd = libm::hypot(bvel[0], bvel[1]);
            if bspd > 2.0 {
                let bux = bvel[0] / bspd;
                let buy = bvel[1] / bspd;
                let max_ray_len = bspd * 0.9;
                let mut est_recv_slot: Option<usize> = None;
                let mut best_ray_score = f64::INFINITY;
                let mut target_xy = {
                    let (ex, ey) =
                        nav_bounds.clamp(bpos[0] + bvel[0] * 0.35, bpos[1] + bvel[1] * 0.35);
                    [ex, ey]
                };
                for o_pos in 0..5 {
                    let o_slot = off_idx * 5 + o_pos;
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
                            let (rx, ry) = nav_bounds.clamp(oxy[0], oxy[1]);
                            target_xy = [rx, ry];
                        }
                    }
                }

                let my_d_est = libm::hypot(target_xy[0] - my_xy[0], target_xy[1] - my_xy[1]);
                if my_d_est < 6.0 {
                    let mut min_other_def_to_target = 99.0_f64;
                    let mut closer_closeout_mate = false;
                    for d_pos in 0..5 {
                        let d_slot = def_idx * 5 + d_pos;
                        if d_slot == slot || !belief.actors[d_slot].active {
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
                                    || (libm::fabs(td_target - my_d_est) <= 0.25
                                        && d_pos < pos_idx)))
                            || (libm::fabs(td_target - my_d_est) <= 0.20 && d_pos < pos_idx)
                        {
                            closer_closeout_mate = true;
                        }
                    }

                    let landing_unguarded = min_other_def_to_target >= 1.80;
                    let is_my_matchup_target = est_recv_slot == Some(my_off_slot);
                    let appropriate_responder = is_my_matchup_target || !closer_closeout_mate;

                    if landing_unguarded && appropriate_responder {
                        out.push(Affordance {
                            kind: IntentKind::RotateCloseout,
                            target_slot: est_recv_slot.map_or(0xFF, |s| s as u8),
                            target_xy,
                            expected_value: 0.96 + (6.0 - my_d_est as f32) * 0.07,
                            spacing_value: 0.12,
                            coach_alignment: coach.perimeter_pressure * 0.12,
                            risk_cost: 0.08,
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

        // 3. 持球主防逻辑（GuardBall + 挡拆应对：FightOverScreen / GoUnderScreen / SwitchAssign）
        if is_on_ball {
            let to_rim_x = rim_xy.0 - my_off_xy[0];
            let to_rim_y = rim_xy.1 - my_off_xy[1];
            let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
            let ux = to_rim_x / to_rim_len;
            let uy = to_rim_y / to_rim_len;

            // 1v1 射手重力核心公式：
            // 射手三分威胁越高、越靠近外线、己方外线施压越高 -> 贴防间距越紧（~0.85m）；
            // 弱射手 -> 防守人自然退步放投防突破（~1.85m）！
            let base_gap = 2.20
                - f64::from(shooter_gravity) * 1.32
                - f64::from(coach.perimeter_pressure) * 0.22
                + f64::from(my_off_speed) * 0.18;
            let handler_gathered = my_off_belief.dribble_gathered;
            let guard_gap = if handler_gathered {
                base_gap.min(0.84).clamp(0.75, 0.88)
            } else {
                base_gap.clamp(0.82, 2.25)
            }
            .min(to_rim_len * 0.72);
            let (gx, gy) =
                nav_bounds.clamp(my_off_xy[0] + ux * guard_gap, my_off_xy[1] + uy * guard_gap);
            let guard_xy = [gx, gy];
            // 先检测持球人身边是否有进攻掩护者（仅通过 WorldBelief 可见姿态与位置）
            let mut screen_xy_opt: Option<(u8, [f64; 2])> = None;
            for o_pos in 0..5 {
                let o_slot = off_idx * 5 + o_pos;
                if o_slot == my_off_slot || !belief.actors[o_slot].active {
                    continue;
                }
                let os = &belief.actors[o_slot];
                let d_to_h = libm::hypot(os.pos_xy[0] - my_off_xy[0], os.pos_xy[1] - my_off_xy[1]);
                let d_to_me = libm::hypot(os.pos_xy[0] - my_xy[0], os.pos_xy[1] - my_xy[1]);
                let o_spd = libm::hypot(os.vel_xy[0], os.vel_xy[1]);
                let called_screener_approaching =
                    handler_calling_screen && handler_screen_target == o_slot as u8 && d_to_h < 3.4;
                let setting_screen = os.action_cue == PlayerActionState::SetScreen as u8
                    || (d_to_h < 2.1 && d_to_me < 1.35 && o_spd < 2.2)
                    || called_screener_approaching;
                if d_to_h < 3.4 && setting_screen {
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
                target_slot: my_off_slot as u8,
                target_xy: guard_xy,
                expected_value: 0.95,
                spacing_value: 0.10,
                coach_alignment: coach.perimeter_pressure * 0.10,
                risk_cost: 0.05 + screen_collision_risk,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_WINDUP
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::SCREEN_CONTACT,
            });

            if let Some((scr_slot, scr_xy)) = screen_xy_opt {
                // 挡拆三选一：FightOverScreen（挤过）vs GoUnderScreen（绕下）vs SwitchAssign（换防）
                let (ox, oy) = nav_bounds.clamp(my_off_xy[0] + ux * 0.78, my_off_xy[1] + uy * 0.78);
                let over_xy = [ox, oy];
                let (ux_p, uy_p) = nav_bounds.clamp(scr_xy[0] + ux * 1.15, scr_xy[1] + uy * 1.15);
                let under_xy = [ux_p, uy_p];
                let screen_cue_readiness = if handler_calling_screen {
                    0.08_f32
                } else {
                    0.0
                };
                // 射手重力高 -> 挤过或换防；弱射手 -> 绕下更优
                out.push(Affordance {
                    kind: IntentKind::FightOverScreen,
                    target_slot: my_off_slot as u8,
                    target_xy: over_xy,
                    expected_value: 0.84 + shooter_gravity * 0.45 + screen_cue_readiness,
                    spacing_value: 0.08,
                    coach_alignment: coach.perimeter_pressure * 0.25 + coach.pnr_blitz_bias * 0.15,
                    risk_cost: 0.12,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_WINDUP
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
                out.push(Affordance {
                    kind: IntentKind::GoUnderScreen,
                    target_slot: my_off_slot as u8,
                    target_xy: under_xy,
                    expected_value: 0.82 + (1.0 - shooter_gravity) * 0.50 + screen_cue_readiness,
                    spacing_value: 0.10,
                    coach_alignment: coach.pnr_drop_bias * 0.34,
                    risk_cost: shooter_gravity * 0.24,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_WINDUP
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
                out.push(Affordance {
                    kind: IntentKind::SwitchAssign,
                    target_slot: scr_slot,
                    target_xy: {
                        let (sx, sy) =
                            nav_bounds.clamp(scr_xy[0] + ux * 0.95, scr_xy[1] + uy * 0.95);
                        [sx, sy]
                    },
                    expected_value: 0.86 + shooter_gravity * 0.22 + screen_cue_readiness,
                    spacing_value: 0.14,
                    coach_alignment: coach.pnr_switch_bias * 0.40,
                    risk_cost: 0.10,
                    commit_ticks: 5,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_WINDUP
                        | abort_flags::SHOT_RELEASED,
                });
            }
            return;
        }

        // 4. 无球防守逻辑：贴防/锁射手 vs 面对突破的三选一真实博弈（HelpRim vs StuntRecover vs DenyPass/StayHome）
        let to_rim_x = rim_xy.0 - my_off_xy[0];
        let to_rim_y = rim_xy.1 - my_off_xy[1];
        let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
        let ux = to_rim_x / to_rim_len;
        let uy = to_rim_y / to_rim_len;

        // 基础无球站位：由传球飞行时间 × 防守扑防可达距离反推强侧一传位三分射手最大安全间距，避免 1.89–2.45m 放空
        let dist_off_to_ball =
            libm::hypot(my_off_xy[0] - handler_xy[0], my_off_xy[1] - handler_xy[1]);
        let pass_flight_t = (dist_off_to_ball / 15.5).clamp(0.15, 0.65);
        let closeout_reach = pass_flight_t * 4.2;
        let base_off_gap =
            2.45 - f64::from(shooter_gravity) * 1.50 - f64::from(coach.perimeter_pressure) * 0.22
                + (dist_off_to_ball * 0.05).min(0.50);
        let pass_prox = ((8.5 - dist_off_to_ball) / 2.5).clamp(0.0, 1.0);
        let grav_weight = ((f64::from(shooter_gravity) - 0.35) / 0.45).clamp(0.0, 1.0);
        let tight_cap =
            (0.88 + closeout_reach * (1.0 - f64::from(shooter_gravity) * 0.72)).clamp(0.88, 1.55);
        let one_pass_blend = pass_prox * grav_weight;
        let one_pass_cap = 2.85 * (1.0 - one_pass_blend) + tight_cap * one_pass_blend;
        let off_gap = base_off_gap
            .min(one_pass_cap)
            .clamp(0.85, 2.85)
            .min(to_rim_len * 0.72);
        // 微微向球-筐方向偏置（帮助视野兼顾人与球）
        let to_ball_x = handler_xy[0] - my_off_xy[0];
        let to_ball_y = handler_xy[1] - my_off_xy[1];
        let to_ball_len = libm::hypot(to_ball_x, to_ball_y).max(0.2);
        let own_paint_ds = self.state.players[usize::from(roster)].paint_timer_ds;
        let (mut raw_sx, mut raw_sy) = (
            my_off_xy[0] + ux * off_gap * 0.78 + (to_ball_x / to_ball_len) * off_gap * 0.22,
            my_off_xy[1] + uy * off_gap * 0.78 + (to_ball_y / to_ball_len) * off_gap * 0.22,
        );
        // NailHelper 向罚球线钉子位收缩占位；LowMan 在弱侧向篮下中轴（"I"位）沉降预备护框（均受射手重力约束）
        if shell.role == ShellRole::NailHelper {
            let nail_pull = (1.0 - f64::from(shooter_gravity) * 0.65).clamp(0.08, 0.35) * 0.32;
            raw_sx = raw_sx * (1.0 - nail_pull) + shell.nail_xy[0] * nail_pull;
            raw_sy = raw_sy * (1.0 - nail_pull) + shell.nail_xy[1] * nail_pull;
        } else if shell.role == ShellRole::LowMan && my_off_xy[0] * attack_dir > 1.0 {
            // LowMan 在球位于翼侧/弧顶时提前向中轴“I”位沉降，确保突破破线后 <= 0.4s 物理可达护框
            let ball_far = ((dist_off_to_ball - 3.8) / 4.2).clamp(0.28, 1.0);
            let grav_relax = (1.0 - f64::from(shooter_gravity) * 0.68).clamp(0.20, 0.92);
            let sink_pull = (ball_far * grav_relax * 0.72).clamp(0.12, 0.66);
            let low_anchor_x = rim_xy.0 - attack_dir * 2.05;
            raw_sx = raw_sx * (1.0 - sink_pull) + low_anchor_x * sink_pull;
            raw_sy *= 1.0 - sink_pull * 0.88;
        }
        let (sx, sy) = nav_bounds.clamp(raw_sx, raw_sy);
        let mut stay_xy = [sx, sy];
        if own_paint_ds >= 15
            && self
                .geom
                .footprint_intersects_paint(stay_xy[0], stay_xy[1], attack_dir, 0.0, 0.35)
        {
            let clear_y = (self.geom.paint_width_m * 0.5 + 0.65).min(nav_bounds.max_y);
            let side_y = if my_xy[1] >= 0.0 { clear_y } else { -clear_y };
            stay_xy[1] = side_y;
        }

        // 留守外线锁射手（DenyPass / StayHome）：对位强射手时价值极高！
        let stay_value = 0.62 + shooter_gravity * 0.56;
        out.push(Affordance {
            kind: IntentKind::DenyPass,
            target_slot: my_off_slot as u8,
            target_xy: stay_xy,
            expected_value: stay_value,
            spacing_value: 0.10,
            coach_alignment: coach.perimeter_pressure * 0.14,
            risk_cost: 0.04,
            commit_ticks: 4,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::HANDLER_DRIVING
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED,
        });

        // 对称防守感知：掩护人防守者观测到公开 CallScreen / SlipOrRoll 信号，提前进入延误/沉退/换防/协防博弈
        let guarding_called_screener = handler_calling_screen
            && my_off_belief.active
            && (handler_screen_target == my_off_slot as u8 || dist_off_to_ball < 3.5);
        if guarding_called_screener
            && has_handler
            && my_off_belief.action_cue == PlayerActionState::SetScreen as u8
            && libm::hypot(my_xy[0] - handler_xy[0], my_xy[1] - handler_xy[1]) < 3.2
        {
            let h_to_rim_x = rim_xy.0 - handler_xy[0];
            let h_to_rim_y = rim_xy.1 - handler_xy[1];
            let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
            let (swx, swy) = nav_bounds.clamp(
                handler_xy[0] + (h_to_rim_x / h_to_rim_len) * 0.95,
                handler_xy[1] + (h_to_rim_y / h_to_rim_len) * 0.95,
            );
            out.push(Affordance {
                kind: IntentKind::SwitchAssign,
                target_slot: handler_slot as u8,
                target_xy: [swx, swy],
                expected_value: 0.84 + coach.pnr_switch_bias * 0.22,
                spacing_value: 0.12,
                coach_alignment: coach.pnr_switch_bias * 0.36,
                risk_cost: 0.12,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_WINDUP
                    | abort_flags::SHOT_RELEASED,
            });
        }

        // X-Out 轮转：仅当 WeakSidePerimeter 观测到 LowMan 已收缩护框且放空弱侧底角/外线时触发
        if shell.role == ShellRole::WeakSidePerimeter && shell.low_man_collapsed {
            if let Some(vac_xy) = shell.vacated_low_man_off_xy {
                let (rx, ry) = nav_bounds.clamp(
                    my_off_xy[0] * 0.45 + vac_xy[0] * 0.55,
                    my_off_xy[1] * 0.45 + vac_xy[1] * 0.55,
                );
                out.push(Affordance {
                    kind: IntentKind::RotateCloseout,
                    target_slot: 0xFF,
                    target_xy: [rx, ry],
                    expected_value: 0.86 + coach.help_aggressiveness * 0.16,
                    spacing_value: 0.16,
                    coach_alignment: coach.help_aggressiveness * 0.14,
                    risk_cost: shooter_gravity * shooter_gravity * 0.35,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
        }

        // 面对突破/内线威胁/公开挡拆与顺下信号的壳层分工协防博弈（杜绝全队同时向球收缩）
        let handler_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        let drive_threat = shell.rim_help_triggered
            || shell.handler_penetrating_perimeter
            || guarding_called_screener
            || my_off_slip_or_roll
            || any_roller_visible;
        if drive_threat {
            let help_iq = f32::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
            let blk = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
            let my_dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
            let rim_reachability = ((7.5 - my_dist_rim).max(0.0) / 6.0) as f32;
            // 持球人距篮筐很远（如后场推进）时威胁平滑衰减，进入前场或近筐时威胁拉满
            let dist_threat_scale = ((14.0 - handler_dist_rim) / 8.0).clamp(0.15, 1.0) as f32;
            let threat_intensity = if handler_is_driving {
                0.85_f32 * dist_threat_scale
            } else {
                ((5.5 - handler_dist_rim) / 4.0).clamp(0.2, 0.8) as f32
            };

            // 放空自己对位射手的期望失分代价（射手三分越高、越准，代价越大！）
            let leave_shooter_cost = shooter_gravity * shooter_gravity * 0.92;

            // 自身油漆区计时意识（NBA 防守三秒违例代价 ≈ 1 罚 + 对手球权，超过 1.6s 时自然拉出禁区重置）
            let def_3s_risk = if own_paint_ds >= 16 {
                ((f32::from(own_paint_ds) - 14.0) * 0.14).min(1.60)
            } else {
                0.0
            };

            // 去中心化护框协防去重（仅读 WorldBelief，不偷读队友意图）：
            // 若已有更近队友处于护框位或正向篮筐收缩，显著衰减自身 HelpRim 效用，根除多人扎堆油漆区
            let mut rim_helpers_closer = 0u8;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                if d_slot == slot || !belief.actors[d_slot].active {
                    continue;
                }
                let ds = &belief.actors[d_slot];
                let to_rim_dx = rim_xy.0 - ds.pos_xy[0];
                let to_rim_dy = rim_xy.1 - ds.pos_xy[1];
                let td_rim = libm::hypot(to_rim_dx, to_rim_dy);
                let vel_to_rim = if td_rim > 0.2 {
                    (ds.vel_xy[0] * to_rim_dx + ds.vel_xy[1] * to_rim_dy) / td_rim
                } else {
                    0.0
                };
                if td_rim + 0.35 < my_dist_rim
                    && (td_rim < 3.4 || (td_rim < 5.0 && vel_to_rim > 0.8))
                {
                    rim_helpers_closer += 1;
                }
            }
            let help_dup_pen = (f32::from(rim_helpers_closer) * 0.58).min(1.20);

            // A. HelpRim（深度协防护框）：首要职责归属弱侧 LowMan（或掩护者主防/应急无护框者补位），
            //    强侧一传位与弱侧外线射手盯防者严守外线纪律，不盲目收缩油漆区。
            let allow_help_rim = match shell.role {
                ShellRole::LowMan => {
                    shell.rim_help_triggered || guarding_called_screener || my_off_slip_or_roll
                }
                ShellRole::NailHelper => {
                    guarding_called_screener
                        || my_off_slip_or_roll
                        || (rim_helpers_closer == 0 && handler_dist_rim < 4.0)
                }
                ShellRole::StrongSideDeny => {
                    guarding_called_screener
                        || my_off_slip_or_roll
                        || (rim_helpers_closer == 0 && handler_dist_rim < 2.8)
                }
                ShellRole::WeakSidePerimeter => {
                    guarding_called_screener
                        || my_off_slip_or_roll
                        || (rim_helpers_closer == 0 && handler_dist_rim < 3.2)
                }
                ShellRole::OnBall => false,
            };
            if allow_help_rim {
                let (hrx, hry) = nav_bounds.clamp(
                    rim_xy.0 - attack_dir * 1.65,
                    (handler_xy[1] * 0.35).clamp(-2.2, 2.2),
                );
                let help_rim_xy = [hrx, hry];
                let pnr_drop_awareness = if guarding_called_screener {
                    0.08 + coach.pnr_drop_bias * 0.14
                } else {
                    0.0
                };
                let roller_tag_awareness = if my_off_slip_or_roll {
                    0.16_f32
                } else if any_roller_visible {
                    0.10_f32 * rim_reachability
                } else {
                    0.0
                };
                let low_man_duty_bonus =
                    if shell.role == ShellRole::LowMan && shell.rim_help_triggered {
                        0.10_f32
                    } else {
                        0.0
                    };
                let help_rim_benefit = 0.55
                    + threat_intensity * 0.52
                    + rim_reachability * 0.25
                    + blk * 0.16
                    + help_iq * 0.12
                    + pnr_drop_awareness
                    + roller_tag_awareness
                    + low_man_duty_bonus;
                // 边际 EPV 权衡：当 LowMan 面对无人补防的直杀篮下且弱侧外线具备 X-Out 轮转条件时，
                // 放空底角射手的真实边际敞口显著低于目送空篮上篮，折扣 leave_shooter_cost 使 LowMan 坚决顶上护框。
                let help_leave_cost = if shell.role == ShellRole::LowMan
                    && rim_helpers_closer == 0
                    && shell.rim_help_triggered
                {
                    if shell.weak_side_xout_ready {
                        leave_shooter_cost * 0.40
                    } else {
                        leave_shooter_cost * 0.58
                    }
                } else {
                    leave_shooter_cost
                };
                out.push(Affordance {
                    kind: IntentKind::HelpRim,
                    target_slot: handler_slot as u8,
                    target_xy: help_rim_xy,
                    expected_value: help_rim_benefit,
                    spacing_value: 0.08,
                    coach_alignment: coach.rim_protect_priority * 0.24
                        + coach.help_aggressiveness * 0.14,
                    risk_cost: help_leave_cost
                        + mem.foul_trouble_caution * 0.12
                        + def_3s_risk
                        + help_dup_pen,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }

            // B. StuntRecover（假协防/钉子位延误回撤）：首要由 NailHelper 在突破越过外线平面时触发，
            //    其余角色仅在面对掩护延误或强侧近距离突破时触发，杜绝无球防守人原地乱晃。
            let allow_stunt = match shell.role {
                ShellRole::NailHelper => {
                    shell.handler_penetrating_perimeter || guarding_called_screener
                }
                ShellRole::LowMan => {
                    shell.handler_penetrating_perimeter
                        || guarding_called_screener
                        || any_roller_visible
                }
                ShellRole::StrongSideDeny => {
                    guarding_called_screener
                        || (shell.handler_penetrating_perimeter
                            && handler_dist_rim < 4.5
                            && dist_off_to_ball < 4.2)
                }
                ShellRole::WeakSidePerimeter => guarding_called_screener || any_roller_visible,
                ShellRole::OnBall => false,
            };
            if allow_stunt {
                let (stx, sty) = if shell.role == ShellRole::NailHelper && !guarding_called_screener
                {
                    nav_bounds.clamp(
                        my_off_xy[0] * 0.45 + shell.nail_xy[0] * 0.35 + handler_xy[0] * 0.20,
                        my_off_xy[1] * 0.45 + shell.nail_xy[1] * 0.35 + handler_xy[1] * 0.20,
                    )
                } else {
                    nav_bounds.clamp(
                        my_off_xy[0] * 0.55 + handler_xy[0] * 0.45,
                        my_off_xy[1] * 0.55 + handler_xy[1] * 0.45,
                    )
                };
                let stunt_xy = [stx, sty];
                let pnr_hedge_awareness = if guarding_called_screener {
                    0.10 + coach.pnr_blitz_bias * 0.14
                } else if any_roller_visible {
                    0.06_f32
                } else {
                    0.0
                };
                let stunt_benefit =
                    0.62 + threat_intensity * 0.34 + help_iq * 0.14 + pnr_hedge_awareness;
                out.push(Affordance {
                    kind: IntentKind::StuntRecover,
                    target_slot: handler_slot as u8,
                    target_xy: stunt_xy,
                    expected_value: stunt_benefit,
                    spacing_value: 0.12,
                    coach_alignment: coach.help_aggressiveness * 0.16,
                    risk_cost: leave_shooter_cost * 0.42,
                    commit_ticks: 3,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
        }
    }
}

#[cfg(test)]
mod wave4b2_tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::harness::ActiveIntent;
    use crate::enums::{CommandSide, GamePhase};
    use crate::model::NullSimSink;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.play_screen_contact_ds = [0, 0];
        engine
    }

    #[test]
    fn call_screen_cue_boosts_set_screen_in_fov_and_not_outside_fov() {
        let mut engine = make_live_engine(101);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Handler (slot 0) at (5.5, 0.0), defender (slot 5) tight at (6.7, 0.0).
        // Teammate big (slot 4) at (9.5, 1.5), other teammates spaced far on wings/corners.
        let off_coords = [
            (5.5, 0.0),
            (6.0, 6.2),
            (6.0, -6.2),
            (11.8, -5.8),
            (9.5, 1.5),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
        }
        let def_coords = [
            (6.7, 0.0),
            (7.5, 5.5),
            (7.5, -5.5),
            (11.2, -5.0),
            (10.5, 1.5),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = core::f64::consts::PI;
        }
        // Make slot 4 a capable big screener.
        let big_rank = usize::from(h[4]) % 15;
        engine.teams[0].players[big_rank].physical.height_cm = 211.0;
        engine.teams[0].players[big_rank].physical.weight_kg = 112.0;
        engine.teams[0].players[big_rank].attributes[AttrIdx::Strength] = 88;

        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.5, 0.0, 1.0];

        // Baseline: handler holds (no CallScreen), slot 4 faces handler -> observe baseline SetScreen EV.
        engine.state.players[usize::from(h[4])].facing_rad = core::f64::consts::PI;
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let base_set = engine.extract_affordances(4, 0, 1);
        let base_screen = base_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("baseline SetScreen affordance should exist");
        let base_ev = base_screen.expected_value;

        // Case A: Handler broadcasts CallScreen targeting slot 4, slot 4 faces handler (IN FOV).
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::CallScreen,
            target_slot: 4,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::CallScreen as u8
        );
        let in_fov_set = engine.extract_affordances(4, 0, 1);
        let in_fov_screen = in_fov_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("in-FOV SetScreen affordance should exist");
        assert!(
            in_fov_screen.expected_value > base_ev + 0.25,
            "CallScreen inside FOV must boost SetScreen EV: in_fov={} vs base={}",
            in_fov_screen.expected_value,
            base_ev
        );

        // Case B: Reset fresh belief and turn slot 4 AWAY from handler (OUTSIDE FOV).
        // Handler is still calling CallScreen, but slot 4 cannot see the gesture -> NO boost!
        engine.player_harnesses[4].belief.last_update_tick = 0;
        engine.state.players[usize::from(h[4])].facing_rad = 0.0; // facing away (+x)
        engine.state.sim_tick = 3;
        engine.update_all_player_beliefs();
        assert!(!engine.player_harnesses[4].belief.actors[0].visible);
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::None as u8
        );
        let out_fov_set = engine.extract_affordances(4, 0, 1);
        let out_fov_screen = out_fov_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("out-of-FOV baseline SetScreen should still exist without boost");
        assert!(
            (out_fov_screen.expected_value - base_ev).abs() < 1.0e-5,
            "CallScreen outside FOV must NOT boost SetScreen EV: out_fov={} vs base={}",
            out_fov_screen.expected_value,
            base_ev
        );
    }

    #[test]
    fn defender_reacts_symmetrically_to_observed_call_screen_and_slip_or_roll() {
        let mut engine = make_live_engine(102);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Place handler (slot 0) at (5.5, 0.0), screener (slot 4) at (8.5, 1.0),
        // screener's defender (slot 9, matchup -> pos 4) at (10.2, 1.0) facing toward ball (-x = PI).
        let off_coords = [
            (5.5, 0.0),
            (6.0, 6.2),
            (6.0, -6.2),
            (11.8, -5.8),
            (8.5, 1.0),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        let def_coords = [
            (6.7, 0.0),
            (7.5, 5.5),
            (7.5, -5.5),
            (11.2, -5.0),
            (10.2, 2.2),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = core::f64::consts::PI;
        }
        engine.state.defense_plans[1].matchups_mut()[4] = 4;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.5, 0.0, 1.0];

        // Baseline: handler holds (no CallScreen, handler dist rim > 5.2m) -> defender 9 has no HelpRim/StuntRecover.
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let base_def = engine.extract_affordances(9, 0, 1);
        assert!(
            !base_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::HelpRim),
            "baseline perimeter hold should not trigger HelpRim for screener defender"
        );

        // Handler visibly signals CallScreen targeting slot 4 -> defender 9 sees it in FOV and elevates HelpRim/StuntRecover readiness.
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::CallScreen,
            target_slot: 4,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();
        assert_eq!(
            engine.player_harnesses[9].belief.actors[0].signal_cue,
            PublicCue::CallScreen as u8
        );
        let cue_def = engine.extract_affordances(9, 0, 1);
        assert!(
            cue_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::HelpRim),
            "screener defender observing CallScreen must evaluate HelpRim/Drop readiness"
        );
        assert!(
            cue_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::StuntRecover),
            "screener defender observing CallScreen must evaluate StuntRecover/Hedge readiness"
        );
    }
}

#[cfg(test)]
mod wave_a_tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::policy;
    use crate::enums::{BallState, CommandSide, GamePhase};
    use crate::model::NullSimSink;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.shot_clock_ds = Some(180);
        engine.state.play_screen_contact_ds = [0, 0];
        engine
    }

    #[test]
    fn open_under_rim_picks_shoot_over_3pt_pass_and_corridor_contest_triggers_kickout() {
        let mut engine = make_live_engine(201);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // Give handler solid layup, teammate 1 elite 3PT in wide-open corner
        let h0_rank = usize::from(h[0]) % 15;
        let h1_rank = usize::from(h[1]) % 15;
        engine.teams[0].players[h0_rank].attributes[AttrIdx::Layup] = 84;
        engine.teams[0].players[h0_rank].tendencies.pass_vs_shoot = 0.50;
        engine.teams[0].players[h0_rank].tendencies.drive_vs_pullup = 0.50;
        engine.teams[0].players[h1_rank].attributes[AttrIdx::ThreePoint] = 92;

        // Handler under the rim (1.6m from rim); open 3PT shooter in corner
        let handler_xy = (rim_xy.0 - attack_dir * 1.6, 0.2);
        let off_coords = [
            handler_xy,
            (rim_xy.0 - attack_dir * 1.4, -6.5), // wide-open 3PT corner shooter
            (rim_xy.0 - attack_dir * 7.6, 4.5),
            (rim_xy.0 - attack_dir * 7.8, -3.8),
            (rim_xy.0 - attack_dir * 6.5, 5.8),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(h[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
            pl.action_state = PlayerActionState::Idle;
        }
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.1];

        // Case A: Defender is BEHIND the shooter (chasedown, within 2.8m of rim but NOT in finish corridor!)
        // Under radial-only rim_protectors + Pass bonus inflation, this used to wrongly pass out to 3PT.
        let def_behind = [
            (handler_xy.0 - attack_dir * 1.1, 0.4), // trailing BEHIND shooter, ~2.7m from rim
            (rim_xy.0 - attack_dir * 5.2, -3.5),
            (rim_xy.0 - attack_dir * 7.2, 4.0),
            (rim_xy.0 - attack_dir * 7.4, -3.2),
            (rim_xy.0 - attack_dir * 5.8, 4.8),
        ];
        for (i, &(x, y)) in def_behind.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(a[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        engine.state.sim_tick = 10;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_open = engine.extract_affordances(0, 0, 1);
        let shoot_open = aff_open
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Shoot)
            .expect("Shoot affordance must exist");
        let pass_open = aff_open
            .as_slice()
            .iter()
            .filter(|c| c.kind == IntentKind::Pass)
            .max_by(|a, b| policy::affordance_utility(a).total_cmp(&policy::affordance_utility(b)))
            .expect("Pass affordance must exist");
        let u_shoot_open = policy::affordance_utility(shoot_open);
        let u_pass_open = policy::affordance_utility(pass_open);
        assert!(
            u_shoot_open > u_pass_open + 0.10,
            "open under-rim Shoot ({u_shoot_open:.3}) must decisively beat perimeter 3PT Pass ({u_pass_open:.3}) when defender is behind shooter"
        );

        // Case B: Two directional rim protectors collapse directly INTO the finish corridor in front of shooter
        engine.state.players[usize::from(a[0])].x_m = rim_xy.0 - attack_dir * 0.75;
        engine.state.players[usize::from(a[0])].y_m = 0.15;
        engine.state.players[usize::from(a[1])].x_m = rim_xy.0 - attack_dir * 0.95;
        engine.state.players[usize::from(a[1])].y_m = 0.45;
        engine.state.sim_tick = 11;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_contested = engine.extract_affordances(0, 0, 1);
        let shoot_cont = aff_contested
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Shoot)
            .expect("Shoot affordance must exist");
        let pass_cont = aff_contested
            .as_slice()
            .iter()
            .filter(|c| c.kind == IntentKind::Pass)
            .max_by(|a, b| policy::affordance_utility(a).total_cmp(&policy::affordance_utility(b)))
            .expect("Pass affordance must exist");
        let u_shoot_cont = policy::affordance_utility(shoot_cont);
        let u_pass_cont = policy::affordance_utility(pass_cont);
        assert!(
            u_pass_cont > u_shoot_cont,
            "directional rim-corridor contest must make kickout Pass ({u_pass_cont:.3}) beat contested Shoot ({u_shoot_cont:.3}) on pure EPV"
        );
    }

    #[test]
    fn set_halfcourt_logo_handler_advances_dribble_instead_of_premature_logo_pass() {
        let mut engine = make_live_engine(202);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // Handler at logo (~11.5m from rim), set half-court defense already back in frontcourt
        let handler_xy = (rim_xy.0 - attack_dir * 11.5, 0.3);
        let off_coords = [
            handler_xy,
            (rim_xy.0 - attack_dir * 6.8, 5.2),
            (rim_xy.0 - attack_dir * 6.8, -5.2),
            (rim_xy.0 - attack_dir * 2.0, 6.4),
            (rim_xy.0 - attack_dir * 2.0, -6.4),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(h[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        // All 5 defenders set in frontcourt guarding their matchups
        let def_coords = [
            (rim_xy.0 - attack_dir * 8.2, 0.2), // primary defender waiting at top of arc
            (rim_xy.0 - attack_dir * 6.0, 4.4),
            (rim_xy.0 - attack_dir * 6.0, -4.4),
            (rim_xy.0 - attack_dir * 2.2, 5.1),
            (rim_xy.0 - attack_dir * 2.2, -5.1),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(a[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.1];
        engine.state.sim_tick = 15;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.player_harnesses[0].next_decision_tick = 0;
        engine.update_all_player_beliefs();
        engine.decide_player_intent(0, 0, 1);

        let intent = engine.player_harnesses[0].intent;
        assert_eq!(
            intent.kind,
            IntentKind::Hold,
            "logo handler against set defense must use controlled Hold dribble (not explosive Drive or premature Pass) into initiation zone, got {:?}",
            intent.kind
        );
        let target_dist_rim = libm::hypot(
            rim_xy.0 - intent.target_xy[0],
            rim_xy.1 - intent.target_xy[1],
        );
        assert!(
            (6.5..=8.8).contains(&target_dist_rim),
            "logo handler controlled Hold target must land in initiation zone (~7.0-8.5m from rim), got {target_dist_rim:.2}m"
        );
    }

    #[test]
    fn defensive_shell_prevents_multiple_defenders_chasing_guarded_pass_or_collapsing() {
        let mut engine = make_live_engine(203);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // 5-out formation: handler on right wing (+y), pass flying to guarded strong-side corner
        let off_coords = [
            (rim_xy.0 - attack_dir * 6.5, 4.5),  // 0: passer (right wing)
            (rim_xy.0 - attack_dir * 1.8, 6.2),  // 1: strong-side corner (receiver)
            (rim_xy.0 - attack_dir * 7.2, -1.6), // 2: weak-side slot
            (rim_xy.0 - attack_dir * 5.8, -5.6), // 3: weak-side wing
            (rim_xy.0 - attack_dir * 1.8, -6.2), // 4: weak-side corner
        ];
        // Defender 1 (slot 6) is ALREADY tightly guarding receiver 1 (1.1m away)!
        let def_coords = [
            (rim_xy.0 - attack_dir * 5.6, 3.8),  // 5: OnBall
            (rim_xy.0 - attack_dir * 2.1, 5.15), // 6: StrongSideDeny (already 1.09m from receiver 1!)
            (rim_xy.0 - attack_dir * 6.0, -1.2), // 7: NailHelper
            (rim_xy.0 - attack_dir * 4.9, -4.5), // 8: WeakSidePerimeter
            (rim_xy.0 - attack_dir * 2.4, -4.4), // 9: LowMan
        ];
        for i in 0..5 {
            engine.state.players[usize::from(h[i])].x_m = off_coords[i].0;
            engine.state.players[usize::from(h[i])].y_m = off_coords[i].1;
            engine.state.players[usize::from(a[i])].x_m = def_coords[i].0;
            engine.state.players[usize::from(a[i])].y_m = def_coords[i].1;
        }
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];

        // Part A: Midair pass flying to ALREADY-GUARDED receiver 1 -> NO non-responsible defender chases it!
        engine.state.ball.ball_state = BallState::PassFlight;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [rim_xy.0 - attack_dir * 4.5, 5.2, 1.4];
        engine.state.ball.velocity_m_s = [attack_dir * 7.5, 2.8, 0.0];
        engine.state.sim_tick = 20;
        engine.update_all_player_beliefs();

        for d_slot in [5usize, 7, 8, 9] {
            let aff = engine.extract_affordances(d_slot, 0, 1);
            assert!(
                !aff.as_slice().iter().any(|c| c.kind == IntentKind::RotateCloseout),
                "non-responsible defender slot {d_slot} must NOT chase midair pass to an already-guarded receiver"
            );
        }

        // Part B: Perimeter hold/drive at 7.5m -> StrongSideDeny (slot 6) and WeakSidePerimeter (slot 8)
        // must NOT collapse into HelpRim!
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [off_coords[0].0, off_coords[0].1, 1.1];
        engine.state.players[usize::from(h[0])].action_state = PlayerActionState::Drive;
        engine.state.sim_tick = 21;
        for d_slot in 5..10 {
            engine.player_harnesses[d_slot].belief.last_update_tick = 0;
        }
        engine.update_all_player_beliefs();

        for d_slot in [6usize, 8] {
            let aff = engine.extract_affordances(d_slot, 0, 1);
            assert!(
                !aff.as_slice().iter().any(|c| c.kind == IntentKind::HelpRim),
                "perimeter shell defender slot {d_slot} must NOT collapse into HelpRim on a 7.9m wing drive"
            );
        }
    }
}
