//! L3 机会识别层（Affordance Extraction）：0 堆分配、固定栈容量、基于个体 `WorldBelief`。
//!
//! 严格遵守公开信息边界：
//! - 只读自身 `PlayerHarness.belief`、`PlayerHarness.memory`、公开球员静态能力与**己方** `CoachIntent`。
//! - 绝不读取对手私有防守方案、对手 `CoachIntent`、或他人的内部 `ActiveIntent`。

use crate::engine::l3_cognition::harness::{abort_flags, IntentKind};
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
                self.extract_on_ball_affordances(slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set);
            } else {
                self.extract_off_ball_affordances(slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set);
            }
        } else {
            self.extract_defense_affordances(slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set);
        }
        let safe_bounds = self.geom.inbounds_nav_bounds(1.25);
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
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
        let in_frontcourt = self.state.ball_in_frontcourt;
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let is_three = self.geom.is_three_pointer(my_xy[0], my_xy[1], attack_dir);
        let urgency = if sc_ds <= 35 {
            1.0_f32
        } else if sc_ds <= 70 {
            0.45_f32
        } else {
            0.0_f32
        };

        // 仅通过 WorldBelief 寻找最近防守人与协防纵深
        let mut nearest_def_d = 99.0_f64;
        let mut nearest_def_slot = 0xFF_u8;
        let mut nearest_def_xy = [rim_xy.0, rim_xy.1];
        let mut nearest_def_vel = [0.0_f64, 0.0_f64];
        let mut rim_protectors = 0u8;
        let mut close_def_count = 0u8;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
            if d < nearest_def_d {
                nearest_def_d = d;
                nearest_def_slot = d_slot as u8;
                nearest_def_xy = ds.pos_xy;
                nearest_def_vel = ds.vel_xy;
            }
            if d < 1.85 {
                close_def_count += 1;
            }
            if libm::hypot(ds.pos_xy[0] - rim_xy.0, ds.pos_xy[1] - rim_xy.1) < 2.8 {
                rim_protectors += 1;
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

        // 尚未推进到前场时，优先稳健推进（Drive/Advance 到弧顶）或传导快攻（已收球时不可运球）
        if !in_frontcourt {
            let is_gathered_bc = self.state.players[usize::from(roster)]
                .footwork
                .dribble_status
                == crate::enums::DribbleStatus::Gathered;
            if !is_gathered_bc {
                let advance_x = (attack_dir * 4.5).clamp(-12.5, 12.5);
                let advance_y = my_xy[1].clamp(-4.0, 4.0);
                out.push(Affordance {
                    kind: IntentKind::Drive,
                    target_slot: nearest_def_slot,
                    target_xy: [advance_x, advance_y],
                    expected_value: 0.92 + coach.pace_bias * 0.15,
                    spacing_value: 0.10,
                    coach_alignment: coach.pace_bias * 0.12,
                    risk_cost: 0.05,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                });
            }
            // 快攻前传机会
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let txy = belief.actors[t_slot].pos_xy;
                if (txy[0] - my_xy[0]) * attack_dir > 3.0 {
                    let pass_d = libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]);
                    if pass_d < 14.5 {
                        let inv_pd = 1.0 / pass_d.max(0.1);
                        let pux = (txy[0] - my_xy[0]) * inv_pd;
                        let puy = (txy[1] - my_xy[1]) * inv_pd;
                        let mut min_lane = 99.0_f64;
                        let mut recv_def = 99.0_f64;
                        for d_pos in 0..5 {
                            let d_slot = def_idx * 5 + d_pos;
                            let ds = &belief.actors[d_slot];
                            if !ds.active {
                                continue;
                            }
                            let td = libm::hypot(ds.pos_xy[0] - txy[0], ds.pos_xy[1] - txy[1]);
                            if td < recv_def {
                                recv_def = td;
                            }
                            let vx = ds.pos_xy[0] - my_xy[0];
                            let vy = ds.pos_xy[1] - my_xy[1];
                            let proj = vx * pux + vy * puy;
                            if proj > 0.5 && proj < pass_d - 0.3 {
                                let perp = libm::fabs(vx * puy - vy * pux);
                                if perp < min_lane {
                                    min_lane = perp;
                                }
                            }
                        }
                        if min_lane > 1.35 && recv_def > 1.5 {
                            let lane_risk = if min_lane < 2.2 { 0.35_f32 } else { 0.08_f32 };
                            out.push(Affordance {
                                kind: IntentKind::Pass,
                                target_slot: t_slot as u8,
                                target_xy: txy,
                                expected_value: 0.74 + pass_attr * 0.16 + coach.pace_bias * 0.12,
                                spacing_value: 0.12,
                                coach_alignment: coach.pace_bias * 0.08,
                                risk_cost: (lane_risk + pass_d as f32 * 0.032).min(0.85),
                                commit_ticks: 2,
                                abort_mask: abort_flags::ALL_LIVE_EVENTS,
                            });
                        }
                    }
                }
            }
            return;
        }

        // 1. Shoot 机会（统一至回合期望得分 EPV 量纲）：计入防守闭合速度、造犯规罚球期望与早攻机会成本
        if dist_rim <= 9.2 {
            let def_to_me_x = my_xy[0] - nearest_def_xy[0];
            let def_to_me_y = my_xy[1] - nearest_def_xy[1];
            let def_closing_v = if nearest_def_d > 0.15 {
                ((nearest_def_vel[0] * def_to_me_x + nearest_def_vel[1] * def_to_me_y) / nearest_def_d)
                    .max(0.0)
            } else {
                0.0
            };
            // 出手风摆窗口（~0.30s）内防守人闭合后的有效干扰距离
            let eff_def_d = (nearest_def_d - def_closing_v * 0.30).max(0.45);
            let contest = ((2.25 - eff_def_d) / 1.65).clamp(0.0, 1.0) as f32;
            let base_make = if dist_rim < 2.2 {
                0.50 + fin_attr * 0.25 - f32::from(rim_protectors) * 0.09
            } else if is_three {
                let range_pen = ((dist_rim - 7.4).max(0.0) * 0.10) as f32;
                0.20 + three_attr * 0.23 - range_pen
            } else {
                0.23 + mid_attr * 0.20
            };
            let eff_make = (base_make * (1.0 - contest * 0.48)).clamp(0.05, 0.82);
            let pts = if is_three { 3.0_f32 } else { 2.0_f32 };
            let ft_pct =
                (0.55 + f32::from(snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38).clamp(0.55, 0.93);
            let shot_foul_p = if dist_rim < 2.2 {
                (0.12 + f32::from(rim_protectors).min(2.0) * 0.06).clamp(0.10, 0.26)
            } else {
                0.02
            };
            let is_cs_rhythm = self.state.players[usize::from(roster)].dribbles_since_catch == 0
                && self.state.sim_tick.saturating_sub(self.state.ball.last_pass_completed_tick) <= 10
                && is_three
                && eff_def_d > 1.85
                && three_attr >= 0.65;
            let cs_bonus = if is_cs_rhythm { 0.07_f32 } else { 0.0 };
            let is_airborne_ball = self.state.players[usize::from(roster)]
                .footwork
                .dribble_status
                == crate::enums::DribbleStatus::AirborneWithBall;
            let airborne_must_shoot = if is_airborne_ball { 2.5_f32 } else { 0.0 };
            let ev = (1.0 - shot_foul_p) * eff_make * pts
                + shot_foul_p * pts * ft_pct
                + cs_bonus
                + airborne_must_shoot;
            // 局内记忆适应：若对手防挡拆频繁绕下（opp_pnr_under_ema 高或连被绕下），且自己在外线空位，干拔收益上扬
            let under_adapt = if is_three && eff_def_d > 1.65 {
                mem.opp_pnr_under_ema * 0.24 + (mem.pnr_under_streak.min(4) as f32) * 0.05
            } else {
                0.0
            };
            let rhythm = (mem.own_shot_rhythm_ema - 0.5) * 0.14;
            // 早攻期（剩余进攻时间充裕）放弃回合去早投存在真实继续回合机会成本（不再对空位 C&S 三分完全豁免）
            let open_rim_layup = dist_rim < 2.1 && rim_protectors == 0 && eff_def_d > 1.25;
            let wide_open_cs_three = is_cs_rhythm && eff_def_d > 2.35;
            let clock_frac = ((f32::from(sc_ds) - 65.0) / 175.0).clamp(0.0, 1.0);
            let clock_option_cost = if is_airborne_ball || open_rim_layup {
                0.0
            } else if wide_open_cs_three {
                clock_frac * 0.24
            } else {
                clock_frac
                    * (0.38
                        + contest * 0.34
                        + if is_three && !is_cs_rhythm { 0.16 } else { 0.0 }
                        + if !is_three && dist_rim >= 2.2 { 0.24 } else { 0.0 })
            };
            let shoot_risk = contest * 0.28
                + clock_option_cost
                + if dist_rim > 8.2 { 0.25 } else { 0.0 };
            out.push(Affordance {
                kind: IntentKind::Shoot,
                target_slot: nearest_def_slot,
                target_xy: [rim_xy.0, rim_xy.1],
                expected_value: ev + under_adapt + rhythm + urgency * 0.65,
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

        // 2. Drive 机会：计算到达篮筐/突破走廊的时间优势 ΔT（已收球 Gathered 时不可运球突破）
        if !is_gathered && dist_rim > 1.9 && dist_rim < 14.0 {
            let def_speed = if nearest_def_slot != 0xFF {
                let dr = self.state.team_states[def_idx].active_lineup_slots
                    [usize::from(nearest_def_slot) % 5];
                if dr != ROSTER_IDX_NONE {
                    f32::from(
                        self.teams[def_idx].players[usize::from(dr) % 15].attributes[AttrIdx::TopSpeed],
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
            // 防守人是否偏离球-筐连线（横向偏移越大，突破 ΔT 越大）
            let rel_dx = nearest_def_xy[0] - my_xy[0];
            let rel_dy = nearest_def_xy[1] - my_xy[1];
            let along = rel_dx * ux + rel_dy * uy;
            let lateral = libm::fabs(rel_dx * uy - rel_dy * ux);
            let angle_adv = if along < 0.2 {
                0.35_f32
            } else {
                (lateral as f32 * 0.25).min(0.32)
            };
            let speed_adv = (speed_attr - def_speed) * 0.45 + (handle_attr - 0.70) * 0.18;
            let rim_congestion = f32::from(rim_protectors) * 0.16;
            // 选择防守人空虚一侧的突破切入点
            let cross = rel_dx * uy - rel_dy * ux;
            let side_sign = if cross >= 0.0 { 1.0 } else { -1.0 };
            let drive_step = (dist_rim * 0.55).clamp(2.0, 4.2);
            let (drive_tx, drive_ty, _screen_rub_ev) = if let Some(sxy) = nearby_screener_xy {
                // 绕掩护肩部切入：路径贴近掩护人，自然诱发物理掩护接触
                let sx_dir = if sxy[1] >= my_xy[1] { 1.0 } else { -1.0 };
                (
                    (sxy[0] + ux * 2.2).clamp(-13.3, 13.3),
                    (sxy[1] + sx_dir * 0.55).clamp(-6.8, 6.8),
                    0.24_f32,
                )
            } else {
                (
                    (my_xy[0] + ux * drive_step - uy * side_sign * 0.85).clamp(-13.3, 13.3),
                    (my_xy[1] + uy * drive_step + ux * side_sign * 0.85).clamp(-6.8, 6.8),
                    0.0_f32,
                )
            };

            let _ = rim_congestion;
            // 统计突破前进走廊上的阻挡防守人（仅单一口径扣分，消除三重重复惩罚）
            let mut path_blockers = 0u8;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let vx = ds.pos_xy[0] - my_xy[0];
                let vy = ds.pos_xy[1] - my_xy[1];
                let proj = vx * ux + vy * uy;
                let perp = libm::fabs(vx * uy - vy * ux);
                if proj > 0.25 && proj < (dist_rim + 0.4).min(5.2) && perp < 1.25 {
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
                if self.geom.is_three_pointer(txy[0], txy[1], attack_dir)
                    && libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]) > 3.5
                {
                    spaced_shooters += 1;
                }
            }
            // 统一 EPV 量纲：从当前距离突入篮下的可达概率 × (终结得分期望 + 造犯规罚球期望) + 吸引协防突分增值
            let dist_factor = (1.0 - ((dist_rim - 3.2).max(0.0) as f32) * 0.048).clamp(0.68, 1.0);
            let p_finish_make = (0.44
                + fin_attr * 0.22
                + angle_adv * 0.30
                + speed_adv * 0.22
                - f32::from(rim_protectors) * 0.10
                - f32::from(path_blockers) * 0.07)
                .clamp(0.20, 0.74);
            let ft_pct =
                (0.55 + f32::from(snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38).clamp(0.55, 0.93);
            let p_foul = (0.13
                + f32::from(rim_protectors).min(2.0) * 0.05
                + (strength_attr - 0.65).max(0.0) * 0.07)
                .clamp(0.10, 0.28);
            let finish_and_ft_ev =
                dist_factor * ((1.0 - p_foul) * p_finish_make * 2.0 + p_foul * 2.0 * ft_pct);
            let kickout_creation_ev = if spaced_shooters >= 1 {
                if rim_protectors >= 1 { 0.12_f32 } else { 0.05_f32 }
            } else {
                0.0
            };
            let screen_bonus = if nearby_screener_xy.is_some() { 0.24_f32 } else { 0.0 };
            let drive_ev = finish_and_ft_ev + kickout_creation_ev + screen_bonus;
            // 单一口径失误/进攻犯规期望损失（按回合丢失概率 × 对手转换 EPV）
            let p_tov = (0.06
                + (1.0 - handle_attr) * 0.08
                + if path_blockers >= 1 && lateral < 0.62 && nearby_screener_xy.is_none() {
                    0.11
                } else {
                    0.0
                }
                + f32::from(close_def_count.saturating_sub(1)) * 0.11)
                .clamp(0.04, 0.40);
            let drive_risk = p_tov * 1.15;
            out.push(Affordance {
                kind: IntentKind::Drive,
                target_slot: nearest_def_slot,
                target_xy: [drive_tx, drive_ty],
                expected_value: drive_ev + urgency * 0.20,
                spacing_value: 0.08,
                coach_alignment: coach.paint_attack_bias * 0.10 + coach.star_usage_bias * 0.06,
                risk_cost: drive_risk,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::DEFENDER_OPENED_LANE,
            });
        }

        // 3. Pass 机会：遍历己方队友（基于 WorldBelief，考虑传球走廊截断风险与接球后投篮/切入收益）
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
            // 提前量预测（0.25s 提前点）
            let lead_xy = [
                (ts.pos_xy[0] + ts.vel_xy[0] * 0.25).clamp(-13.3, 13.3),
                (ts.pos_xy[1] + ts.vel_xy[1] * 0.25).clamp(-6.9, 6.9),
            ];
            let pass_dist = libm::hypot(lead_xy[0] - my_xy[0], lead_xy[1] - my_xy[1]);
            if pass_dist < 1.6 || pass_dist > 15.5 {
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
            let t_is_three = self.geom.is_three_pointer(lead_xy[0], lead_xy[1], attack_dir);
            // 扣除传球飞行耗时内防守人扑防缩距后的预期接球干扰（不按静态瞬间距离虚高估值）
            let pass_flight_t = (pass_dist / 15.5).clamp(0.12, 0.85);
            let expected_catch_def_d = (target_nearest_def - pass_flight_t * 3.4).max(0.65);
            let t_contest = ((2.25 - expected_catch_def_d) / 1.65).clamp(0.0, 1.0) as f32;
            let t_open = ((expected_catch_def_d - 0.85) / 1.9).clamp(0.0, 1.0) as f32;
            let t_three = f32::from(t_snap.attributes[AttrIdx::ThreePoint]) / 99.0;
            let t_fin = f32::from(t_snap.attributes[AttrIdx::Layup]) / 99.0;
            let raw_t_ev = if t_dist_rim < 2.8 {
                (0.48 + t_fin * 0.25) * (1.0 - t_contest * 0.42) * 2.0
            } else if t_is_three && t_dist_rim <= 8.5 {
                (0.21 + t_three * 0.23) * (1.0 - t_contest * 0.48) * 3.0
            } else if t_dist_rim > 8.5 {
                0.68 + 0.16 * t_open
            } else {
                0.76 * (1.0 - t_contest * 0.35)
            };
            let discount = if (t_is_three && t_dist_rim <= 8.5 && expected_catch_def_d > 1.75)
                || (t_dist_rim < 2.8 && expected_catch_def_d > 1.35)
            {
                0.95_f32
            } else {
                0.86_f32
            };
            let ticks_since_catch = self.state.sim_tick.saturating_sub(self.state.ball.last_pass_completed_tick);
            let recent_return_pen = if self.state.ball.last_passer_roster_idx == Some(tr)
                && ticks_since_catch <= 16
            {
                0.46_f32
            } else {
                0.0
            };
            let genuine_extra_look = (t_is_three && t_dist_rim <= 8.4 && expected_catch_def_d > 2.05 && t_three >= 0.68)
                || (t_dist_rim < 2.2 && expected_catch_def_d > 1.45);
            let hot_potato_pen = if ticks_since_catch < 8 && !genuine_extra_look && close_def_count < 2 {
                0.26_f32
            } else {
                0.0
            };
            let t_shoot_ev = (raw_t_ev * discount - recent_return_pen - hot_potato_pen).max(0.05);
            // 若持球人被夹击或突入重兵禁区，分球/突分收益显著提高
            let kickout_bonus = if dist_rim < 3.4 && rim_protectors >= 1 && t_is_three && target_nearest_def > 1.5 {
                0.30_f32
            } else {
                0.0
            };
            let escape_bonus = if close_def_count >= 2 { 0.38 } else { 0.0 }
                + kickout_bonus
                + mem.double_team_freq_ema * 0.08;
            let staleness_pen = (f32::from(ts.staleness_ticks) * 0.03).min(0.30);
            // 如实计入传球被截断引发对手转换快攻的期望失分代价（epv_opp_transition）
            let lane_risk = if min_lane_def < 0.95 {
                0.76 - pass_attr * 0.16
            } else if min_lane_def < 1.55 {
                0.28 - pass_attr * 0.08
            } else if min_lane_def < 2.05 {
                0.10 - pass_attr * 0.03
            } else {
                0.03
            } + (pass_dist as f32 * 0.012).min(0.15);
            let cand = Affordance {
                kind: IntentKind::Pass,
                target_slot: t_slot as u8,
                target_xy: lead_xy,
                expected_value: t_shoot_ev + escape_bonus,
                spacing_value: t_open * 0.08,
                coach_alignment: coach.spacing_bias * 0.08,
                risk_cost: (lane_risk + staleness_pen).max(0.02),
                commit_ticks: 2,
                abort_mask: abort_flags::ALL_LIVE_EVENTS,
            };
            let score = cand.expected_value + cand.spacing_value - cand.risk_cost;
            if best_passes[0].is_none_or(|b| score > b.expected_value + b.spacing_value - b.risk_cost)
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
                let h_adv = ((height_cm - (d_snap.physical.height_cm as f32)) / 18.0).clamp(-0.3, 0.5);
                let s_adv = (strength_attr - f32::from(d_snap.attributes[AttrIdx::Strength]) / 99.0)
                    .clamp(-0.3, 0.4);
                if h_adv + s_adv > 0.12 {
                    let switch_punish = mem.opp_pnr_switch_ema * 0.22;
                    let post_xy = [
                        (my_xy[0] + (rim_xy.0 - my_xy[0]) * 0.35).clamp(-13.2, 13.2),
                        (my_xy[1] + (rim_xy.1 - my_xy[1]) * 0.35).clamp(-5.5, 5.5),
                    ];
                    out.push(Affordance {
                        kind: IntentKind::PostUp,
                        target_slot: nearest_def_slot,
                        target_xy: post_xy,
                        expected_value: 0.90 + h_adv * 0.50 + s_adv * 0.40 + switch_punish,
                        spacing_value: 0.05,
                        coach_alignment: coach.paint_attack_bias * 0.12,
                        risk_cost: 0.13 + f32::from(close_def_count.saturating_sub(1)) * 0.22,
                        commit_ticks: 5,
                        abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                    });
                }
            }
        }

        // 5. CallScreen 机会：外线面对单防压迫时，呼唤附近大个子设障创造优势
        if !is_gathered && dist_rim >= 4.8 && nearest_def_d < 2.35 && sc_ds > 50 && nearby_screener_xy.is_none() {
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
                let td = libm::hypot(
                    belief.actors[t_slot].pos_xy[0] - my_xy[0],
                    belief.actors[t_slot].pos_xy[1] - my_xy[1],
                );
                if td < 7.5 && (t_h >= 200.0 || t_str >= 0.72) {
                    let s_score = t_str * 0.4 + ((t_h - 190.0) / 30.0).clamp(0.0, 0.5)
                        - (td as f32 * 0.04);
                    if best_screener.is_none_or(|b| s_score > b.2) {
                        best_screener = Some((t_slot as u8, belief.actors[t_slot].pos_xy, s_score));
                    }
                }
            }
            if let Some((s_slot, s_xy, s_score)) = best_screener {
                // 等待/引导到掩护侧，绝不靠 set_play_rhythm 人为拖延
                let pressure_need = ((1.75 - nearest_def_d) / 1.2).clamp(0.0, 1.0) as f32;
                out.push(Affordance {
                    kind: IntentKind::CallScreen,
                    target_slot: s_slot,
                    target_xy: [
                        (my_xy[0] * 0.8 + s_xy[0] * 0.2).clamp(-13.0, 13.0),
                        (my_xy[1] * 0.8 + s_xy[1] * 0.2).clamp(-6.5, 6.5),
                    ],
                    expected_value: 0.90 + pressure_need * 0.22 + s_score * 0.14,
                    spacing_value: 0.08,
                    coach_alignment: coach.screen_bias * 0.14,
                    risk_cost: 0.06,
                    commit_ticks: 8,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SCREEN_CONTACT,
                });
            }
        }

        // 6. Hold 机会：耐心阅读/等待无球拉开与掩护落位（进攻时间充裕时保留回合继续 EPV，临近24秒自然衰减）
        let clock_patience = ((f32::from(sc_ds) - 55.0) / 185.0).clamp(0.0, 1.0);
        let hold_ev = 0.86 + clock_patience * 0.24 - urgency * 0.65;
        out.push(Affordance {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            target_xy: my_xy,
            expected_value: hold_ev,
            spacing_value: 0.10,
            coach_alignment: (1.0 - coach.pace_bias) * 0.06,
            risk_cost: 0.04 + f32::from(close_def_count.saturating_sub(1)) * 0.26,
            commit_ticks: 8,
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
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let fin_attr = f32::from(snap.attributes[AttrIdx::Layup]) / 99.0;
        let reb_attr = f32::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0;
        let str_attr = f32::from(snap.attributes[AttrIdx::Strength]) / 99.0;
        let speed_attr = f32::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0;
        let height_cm = snap.physical.height_cm as f32;

        // 若投篮在空中：在 CrashBoard（冲抢前板）与 TransitionBack（退防）之间分化，且分侧落位避免扎堆
        if belief.ball.is_shot {
            let crash_ev = 0.38 + reb_attr * 0.55 + ((5.8 - dist_rim).max(0.0) as f32) * 0.08;
            let back_ev = 0.58 + (1.0 - reb_attr) * 0.35 + ((dist_rim - 4.0).max(0.0) as f32) * 0.08;
            let crash_y = match slot % 5 {
                4 => 1.65,
                3 => -1.65,
                _ => if my_xy[1] >= 0.0 { 2.35 } else { -2.35 },
            };
            let back_y = match slot % 5 {
                0 => 0.0,
                1 => -4.8,
                2 => 4.8,
                3 => -2.6,
                _ => 2.6,
            };
            out.push(Affordance {
                kind: IntentKind::CrashBoard,
                target_slot: 0xFF,
                target_xy: [
                    rim_xy.0 - attack_dir * 1.45,
                    crash_y,
                ],
                expected_value: crash_ev,
                spacing_value: 0.05,
                coach_alignment: coach.paint_attack_bias * 0.12,
                risk_cost: 0.14,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
            out.push(Affordance {
                kind: IntentKind::TransitionBack,
                target_slot: 0xFF,
                target_xy: [0.0, back_y],
                expected_value: back_ev,
                spacing_value: 0.10,
                coach_alignment: (1.0 - coach.paint_attack_bias) * 0.10,
                risk_cost: 0.04,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
            return;
        }

        // 寻找持球人与自身最近防守人（全部从 WorldBelief 读取）
        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler = handler_slot < 10
            && handler_slot / 5 == off_idx
            && belief.actors[handler_slot].active;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };
        let handler_is_driving = has_handler
            && belief.actors[handler_slot].action_cue == PlayerActionState::Drive as u8;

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

        // 若球还在后场，按各自天然通道宽幅落位前场三分底角/侧翼，并对邻近队友施加排斥（避免抵达前场扎堆）
        if !self.state.ball_in_frontcourt {
            let (depth_m, mut lane_y) = match slot % 5 {
                1 => (1.5, -6.25),
                2 => (1.5, 6.25),
                3 => (6.3, -4.75),
                4 => (6.3, 4.75),
                _ => (7.8, 0.0),
            };
            let mut target_x = (rim_xy.0 - attack_dir * depth_m).clamp(-12.9, 12.9);
            if nearest_mate_d < 3.0 {
                let away_x = my_xy[0] - nearest_mate_xy[0];
                let away_y = my_xy[1] - nearest_mate_xy[1];
                let away_len = libm::hypot(away_x, away_y).max(0.1);
                target_x = (target_x + (away_x / away_len) * 1.4).clamp(-12.9, 12.9);
                lane_y = (lane_y + (away_y / away_len) * 1.4).clamp(-6.5, 6.5);
            }
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: [target_x, lane_y],
                expected_value: 0.85,
                spacing_value: 0.18,
                coach_alignment: coach.pace_bias * 0.14,
                risk_cost: 0.04,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED,
            });
            return;
        }

        // 1. Cut（空切机会）：当防守人转头看球（朝向偏离自己 > 1.05 rad）或过度绕前/失位时自然涌现！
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
                let d_now = libm::hypot(ts.pos_xy[0] - rim_xy.0, ts.pos_xy[1] - rim_xy.1);
                let d_fut = libm::hypot(
                    ts.pos_xy[0] + ts.vel_xy[0] * 0.5 - rim_xy.0,
                    ts.pos_xy[1] + ts.vel_xy[1] * 0.5 - rim_xy.1,
                );
                d_now < 3.6 || d_fut < 3.0
            })
            .count();
        if dist_rim > 2.6 && dist_rim < 9.5 && paint_crowd == 0 && (def_turned_head || def_overplaying)
        {
            let head_bonus = if def_turned_head {
                ((def_look_away - 1.0) as f32 * 0.36).clamp(0.15, 0.55)
            } else {
                0.0
            };
            let backdoor_bonus = if def_overplaying { 0.35_f32 } else { 0.0 };
            let cut_target = [
                (rim_xy.0 - attack_dir * 1.45).clamp(-13.2, 13.2),
                (my_xy[1] * 0.22).clamp(-1.8, 1.8),
            ];
            out.push(Affordance {
                kind: IntentKind::Cut,
                target_slot: my_def_slot,
                target_xy: cut_target,
                expected_value: 0.68 + fin_attr * 0.26 + speed_attr * 0.14 + head_bonus + backdoor_bonus,
                spacing_value: 0.10,
                coach_alignment: coach.paint_attack_bias * 0.10,
                risk_cost: 0.12,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_RELEASED,
            });
        }

        // 2. SetScreen（主动设障机会）：当持球人在外线遇紧逼且自身是大个子/强壮掩护者时主动上前设掩护！
        if has_handler && !handler_is_driving {
            let h_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
            let dist_to_handler = libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]);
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
            // 检查是否已有其他队友正在设掩护或明显更靠近持球人，避免多人同时扎堆撞车
            let another_screener = (0..5).any(|p| {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                let td_h = libm::hypot(ts.pos_xy[0] - handler_xy[0], ts.pos_xy[1] - handler_xy[1]);
                ts.action_cue == PlayerActionState::SetScreen as u8
                    || (p >= 3 && td_h + 0.5 < dist_to_handler)
            });
            let is_good_screener = height_cm >= 203.0 || str_attr >= 0.78 || slot % 5 >= 3;
            if h_dist_rim >= 4.5
                && h_def_d < 2.25
                && dist_to_handler > 1.1
                && dist_to_handler < 9.5
                && !another_screener
                && is_good_screener
            {
                // 掩护位置：卡在持球人防守者侧翼（阻挡其追击持球人向中路/篮筐的路径）
                let side_y = if handler_xy[1] >= 0.0 { -1.0 } else { 1.0 };
                let screen_x = (h_def_xy[0] - attack_dir * 0.12).clamp(-13.0, 13.0);
                let screen_y = (h_def_xy[1] + side_y * 0.66).clamp(-6.6, 6.6);
                let pressure_factor = ((2.25 - h_def_d) / 1.5).clamp(0.0, 1.0) as f32;
                let big_factor = ((height_cm - 190.0) / 28.0).clamp(0.0, 0.45) + str_attr * 0.25;
                out.push(Affordance {
                    kind: IntentKind::SetScreen,
                    target_slot: handler_slot as u8,
                    target_xy: [screen_x, screen_y],
                    expected_value: 0.96 + pressure_factor * 0.42 + big_factor,
                    spacing_value: 0.16,
                    coach_alignment: coach.screen_bias * 0.26,
                    risk_cost: 0.07 + (dist_to_handler as f32 * 0.020),
                    commit_ticks: 9,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::SHOT_RELEASED,
                });
            }
        }

        // 3. PopOut（外弹接球机会）：刚设完掩护或在内线拥挤时，且有投射能力，外弹到无人占据的三分 45°
        if dist_rim < 6.2 && three_attr >= 0.68 {
            let pop_x = (rim_xy.0 - attack_dir * 7.65).clamp(-13.0, 13.0);
            let pref_y = if my_xy[1] >= 0.0 { 4.4 } else { -4.4 };
            let is_pop_clear = |py: f64| -> bool {
                (0..5).all(|p| {
                    let s = off_idx * 5 + p;
                    s == slot
                        || !belief.actors[s].active
                        || libm::hypot(
                            belief.actors[s].pos_xy[0] - pop_x,
                            belief.actors[s].pos_xy[1] - py,
                        ) > 3.8
                })
            };
            let chosen_pop_y = if is_pop_clear(pref_y) {
                Some(pref_y)
            } else if is_pop_clear(-pref_y) {
                Some(-pref_y)
            } else {
                None
            };
            let was_screening = harness.intent.kind == IntentKind::SetScreen
                && harness.intent.elapsed_ticks >= 4;
            if let Some(pop_y) = chosen_pop_y {
            let pop_ev = 0.54 + three_attr * 0.28 + if was_screening { 0.38 } else { 0.0 };
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: 0xFF,
                target_xy: [pop_x, pop_y],
                expected_value: pop_ev,
                spacing_value: 0.18,
                coach_alignment: coach.spacing_bias * 0.16,
                risk_cost: 0.06,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
            }
        }

        // 4. 第一性原理空间效用评估：惩罚与队友过近（挤占同一防守人的协防半径 < 3.6m），
        //    从半场几何三分/底角/侧翼/扣篮点中选择无人占据且传球视线清晰的最优拉开点，绝不互相撞车。
        let _ = nearest_mate_xy;
        let eval_spot_spacing = |cand_xy: [f64; 2], check_claim: bool| -> (f32, f64) {
            let my_d_to_spot = libm::hypot(cand_xy[0] - my_xy[0], cand_xy[1] - my_xy[1]);
            let mut min_m = 99.0_f64;
            let mut claimed_pen = 0.0_f32;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let ts = &belief.actors[t_slot];
                let d_now = libm::hypot(ts.pos_xy[0] - cand_xy[0], ts.pos_xy[1] - cand_xy[1]);
                // 结合队友速度外推（纯 WorldBelief 公开运动轨迹预测），避免两名无球球员同时冲向同一空位
                let fut_x = ts.pos_xy[0] + ts.vel_xy[0] * 0.65;
                let fut_y = ts.pos_xy[1] + ts.vel_xy[1] * 0.65;
                let d_fut = libm::hypot(fut_x - cand_xy[0], fut_y - cand_xy[1]);
                let d_eff = d_now.min(d_fut);
                if d_eff < min_m {
                    min_m = d_eff;
                }
                // 空间归属对称破缺：若已有队友更靠近该空位，或双方等距时按槽位序号破缺，杜绝同拍撞车
                if check_claim && d_eff < 5.4 {
                    if d_eff + 0.50 < my_d_to_spot {
                        claimed_pen = claimed_pen.max(0.75);
                    } else if libm::fabs(d_eff - my_d_to_spot) <= 0.50 && t_slot < slot {
                        claimed_pen = claimed_pen.max(0.58);
                    }
                }
            }
            let crowd_pen = if min_m < 4.2 {
                let x = ((4.2 - min_m) / 2.2) as f32;
                (x * x * 1.15).min(1.60)
            } else {
                0.0
            };
            let c_dist_rim = libm::hypot(rim_xy.0 - cand_xy[0], rim_xy.1 - cand_xy[1]);
            let c_is_three = self.geom.is_three_pointer(cand_xy[0], cand_xy[1], attack_dir)
                && c_dist_rim <= 8.5;
            let role_fit = if c_is_three {
                0.26 + three_attr * 0.28
            } else if c_dist_rim < 2.6 && three_attr < 0.60 {
                0.32
            } else {
                0.04
            };
            // 传球距离适中且不贴近持球人
            let d_handler = libm::hypot(handler_xy[0] - cand_xy[0], handler_xy[1] - cand_xy[1]);
            let pass_window = if d_handler > 3.6 && d_handler < 11.8 {
                0.12_f32
            } else {
                -0.18_f32
            };
            (role_fit + pass_window - crowd_pen - claimed_pen, min_m)
        };

        let (cur_spot_val, cur_min_mate) = eval_spot_spacing(my_xy, false);
        let need_separate = cur_min_mate < 3.70;
        let need_react_drive = handler_is_driving
            && libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]) < 4.5;
        let in_bad_midrange = dist_rim > 2.5 && dist_rim < 6.8 && three_attr >= 0.64;

        let candidate_spots: [[f64; 2]; 7] = [
            [(rim_xy.0 - attack_dir * 1.45).clamp(-12.9, 12.9), 6.35],   // 强/弱底角 +
            [(rim_xy.0 - attack_dir * 1.45).clamp(-12.9, 12.9), -6.35],  // 强/弱底角 -
            [(rim_xy.0 - attack_dir * 6.05).clamp(-12.9, 12.9), 5.25],   // 45° 侧翼 +
            [(rim_xy.0 - attack_dir * 6.05).clamp(-12.9, 12.9), -5.25],  // 45° 侧翼 -
            [(rim_xy.0 - attack_dir * 7.85).clamp(-12.9, 12.9), 0.0],    // 弧顶三分
            [(rim_xy.0 - attack_dir * 1.55).clamp(-12.9, 12.9), 2.55],   // 扣篮点 +
            [(rim_xy.0 - attack_dir * 1.55).clamp(-12.9, 12.9), -2.55],  // 扣篮点 -
        ];
        let mut best_spot = candidate_spots[0];
        let mut best_spot_val = f32::NEG_INFINITY;
        for &c_xy in &candidate_spots {
            let (val, _) = eval_spot_spacing(c_xy, true);
            let move_cost = (libm::hypot(c_xy[0] - my_xy[0], c_xy[1] - my_xy[1]) as f32 * 0.045).min(0.38);
            let net = val - move_cost;
            if net > best_spot_val {
                best_spot_val = net;
                best_spot = c_xy;
            }
        }
        // 若最优候选点仍与队友过近，沿公开位置反方向施加连续排斥微调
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
            if d < 3.2 {
                let (ux, uy) = if d > 0.1 {
                    (dx / d, dy / d)
                } else {
                    (0.0, if slot > t_slot { 1.0 } else { -1.0 })
                };
                let push = (3.2 - d) * 0.75;
                rep_x += ux * push;
                rep_y += uy * push;
            }
        }
        if libm::hypot(rep_x, rep_y) > 0.05 {
            best_spot = [
                (best_spot[0] + rep_x).clamp(-12.9, 12.9),
                (best_spot[1] + rep_y).clamp(-6.5, 6.5),
            ];
        }

        if need_separate || need_react_drive || in_bad_midrange || best_spot_val > cur_spot_val + 0.20 {
            let urgency_reloc = if cur_min_mate < 2.60 {
                0.68_f32
            } else if need_separate {
                0.46_f32
            } else if need_react_drive {
                0.30_f32
            } else {
                0.18_f32
            };
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: best_spot,
                expected_value: 0.66 + urgency_reloc + best_spot_val.clamp(-0.20, 0.55),
                spacing_value: 0.28,
                coach_alignment: coach.spacing_bias * 0.14,
                risk_cost: 0.04,
                commit_ticks: 7,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 5. HoldSpace（稳脚拉开牵制）：站位宽敞合理且条件未变时稳稳站住（绝无 sin 摆动！）；拥挤时强制让位给 Relocate
        let good_spot = !need_separate
            && !need_react_drive
            && (self.geom.is_three_pointer(my_xy[0], my_xy[1], attack_dir) || dist_rim < 2.6);
        let severe_crowd_pen = if cur_min_mate < 2.60 {
            ((2.60 - cur_min_mate) as f32 * 0.75 + 0.45).min(1.40)
        } else if need_separate {
            0.35
        } else {
            0.02
        };
        out.push(Affordance {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: my_xy,
            expected_value: (0.72 + cur_spot_val.clamp(-0.65, 0.45) + if good_spot { 0.14 } else { 0.0 }).max(0.10),
            spacing_value: if good_spot { 0.20 } else { 0.04 },
            coach_alignment: coach.spacing_bias * 0.10,
            risk_cost: severe_crowd_pen,
            commit_ticks: 6,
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

        // 投篮在空中：卡位 BoxOut
        if belief.ball.is_shot {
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
            let box_xy = [
                (off_xy[0] + (to_rim_x / len) * 0.75).clamp(-13.4, 13.4),
                (off_xy[1] + (to_rim_y / len) * 0.75).clamp(-7.0, 7.0),
            ];
            out.push(Affordance {
                kind: IntentKind::BoxOut,
                target_slot: my_off_slot as u8,
                target_xy: box_xy,
                expected_value: 1.05,
                spacing_value: 0.10,
                coach_alignment: coach.rim_protect_priority * 0.12,
                risk_cost: 0.04,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
            });
            return;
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
        // 综合射手威胁 [0.0, 1.0]：三分能力越高、本场越准，射手重力越强！
        let shooter_gravity = (my_off_three * 0.78 + my_off_hot * 0.22).clamp(0.20, 1.0);

        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler = handler_slot < 10
            && handler_slot / 5 == off_idx
            && belief.actors[handler_slot].active;
        let is_on_ball = has_handler && handler_slot == my_off_slot;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };
        let handler_is_driving = has_handler
            && belief.actors[handler_slot].action_cue == PlayerActionState::Drive as u8;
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
                let def_spd = libm::hypot(belief.actors[slot].vel_xy[0], belief.actors[slot].vel_xy[1]);
                let contest_r = if def_spd > 0.5 || d > 0.90 {
                    (d * 0.45).min(0.85)
                } else {
                    0.85
                };
                let contest_xy = [
                    (my_off_xy[0] + dx * inv * contest_r).clamp(-13.4, 13.4),
                    (my_off_xy[1] + dy * inv * contest_r).clamp(-7.0, 7.0),
                ];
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

        // 2. 传球飞行中：若球正飞向无人盯防的进攻人，最近防守人自主触发 RotateCloseout 扑防！
        if belief.ball.in_flight && !belief.ball.is_shot {
            let bvel = belief.ball.vel_xy;
            let bspd = libm::hypot(bvel[0], bvel[1]);
            if bspd > 2.0 {
                // 仅用球的位置与速度外推落点方向（绝不偷看 pass.target_pos_m！）
                let est_xy = [
                    (belief.ball.pos_xy[0] + bvel[0] * 0.35).clamp(-13.4, 13.4),
                    (belief.ball.pos_xy[1] + bvel[1] * 0.35).clamp(-7.0, 7.0),
                ];
                let my_d_est = libm::hypot(est_xy[0] - my_xy[0], est_xy[1] - my_xy[1]);
                if my_d_est < 5.5 {
                    out.push(Affordance {
                        kind: IntentKind::RotateCloseout,
                        target_slot: 0xFF,
                        target_xy: est_xy,
                        expected_value: 0.96 + (5.5 - my_d_est as f32) * 0.08,
                        spacing_value: 0.12,
                        coach_alignment: coach.perimeter_pressure * 0.12,
                        risk_cost: 0.08,
                        commit_ticks: 4,
                        abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                    });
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
            let base_gap = 2.05
                - f64::from(shooter_gravity) * 1.10
                - f64::from(coach.perimeter_pressure) * 0.22
                + f64::from(my_off_speed) * 0.18;
            let handler_gathered = my_off_belief.dribble_gathered;
            let guard_gap = if handler_gathered {
                base_gap.min(0.84).clamp(0.75, 0.88)
            } else {
                base_gap.clamp(0.82, 2.25)
            }
            .min(to_rim_len * 0.72);
            let guard_xy = [
                (my_off_xy[0] + ux * guard_gap).clamp(-13.4, 13.4),
                (my_off_xy[1] + uy * guard_gap).clamp(-7.0, 7.0),
            ];
            // 先检测持球人身边是否有进攻掩护者（仅通过 WorldBelief 可见姿态与位置）
            let mut screen_xy_opt: Option<(u8, [f64; 2])> = None;
            for o_pos in 0..5 {
                let o_slot = off_idx * 5 + o_pos;
                if o_slot == my_off_slot || !belief.actors[o_slot].active {
                    continue;
                }
                let os = &belief.actors[o_slot];
                let d_to_h = libm::hypot(os.pos_xy[0] - my_off_xy[0], os.pos_xy[1] - my_off_xy[1]);
                if d_to_h < 2.6 && os.action_cue == PlayerActionState::SetScreen as u8 {
                    screen_xy_opt = Some((o_slot as u8, os.pos_xy));
                    break;
                }
            }

            // 若掩护人已就位，硬顶常规 GuardBall 会撞墙失位，存在真实掩护碰撞代价
            let screen_collision_risk = if screen_xy_opt.is_some() { 0.42_f32 } else { 0.0 };
            out.push(Affordance {
                kind: IntentKind::GuardBall,
                target_slot: my_off_slot as u8,
                target_xy: guard_xy,
                expected_value: 0.95,
                spacing_value: 0.10,
                coach_alignment: coach.perimeter_pressure * 0.10,
                risk_cost: 0.05 + screen_collision_risk,
                commit_ticks: 3,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::SCREEN_CONTACT,
            });

            if let Some((scr_slot, scr_xy)) = screen_xy_opt {
                // 挡拆三选一：FightOverScreen（挤过）vs GoUnderScreen（绕下）vs SwitchAssign（换防）
                let over_xy = [
                    (my_off_xy[0] + ux * 0.78).clamp(-13.4, 13.4),
                    (my_off_xy[1] + uy * 0.78).clamp(-7.0, 7.0),
                ];
                let under_xy = [
                    (scr_xy[0] + ux * 1.15).clamp(-13.4, 13.4),
                    (scr_xy[1] + uy * 1.15).clamp(-7.0, 7.0),
                ];
                // 射手重力高 -> 挤过或换防；弱射手 -> 绕下更优
                out.push(Affordance {
                    kind: IntentKind::FightOverScreen,
                    target_slot: my_off_slot as u8,
                    target_xy: over_xy,
                    expected_value: 0.84 + shooter_gravity * 0.45,
                    spacing_value: 0.08,
                    coach_alignment: coach.perimeter_pressure * 0.25 + coach.pnr_blitz_bias * 0.15,
                    risk_cost: 0.12,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                });
                out.push(Affordance {
                    kind: IntentKind::GoUnderScreen,
                    target_slot: my_off_slot as u8,
                    target_xy: under_xy,
                    expected_value: 0.82 + (1.0 - shooter_gravity) * 0.50,
                    spacing_value: 0.10,
                    coach_alignment: coach.pnr_drop_bias * 0.34,
                    risk_cost: shooter_gravity * 0.24,
                    commit_ticks: 4,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
                });
                out.push(Affordance {
                    kind: IntentKind::SwitchAssign,
                    target_slot: scr_slot,
                    target_xy: [
                        (scr_xy[0] + ux * 0.95).clamp(-13.4, 13.4),
                        (scr_xy[1] + uy * 0.95).clamp(-7.0, 7.0),
                    ],
                    expected_value: 0.86 + shooter_gravity * 0.22,
                    spacing_value: 0.14,
                    coach_alignment: coach.pnr_switch_bias * 0.40,
                    risk_cost: 0.10,
                    commit_ticks: 5,
                    abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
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
        let dist_off_to_ball = libm::hypot(my_off_xy[0] - handler_xy[0], my_off_xy[1] - handler_xy[1]);
        let pass_flight_t = (dist_off_to_ball / 15.5).clamp(0.15, 0.65);
        let closeout_reach = pass_flight_t * 4.2;
        let base_off_gap = 2.45
            - f64::from(shooter_gravity) * 1.50
            - f64::from(coach.perimeter_pressure) * 0.22
            + (dist_off_to_ball * 0.05).min(0.50);
        let one_pass_cap = if dist_off_to_ball < 7.8 && shooter_gravity >= 0.62 {
            (0.88 + closeout_reach * (1.0 - f64::from(shooter_gravity) * 0.72)).clamp(0.88, 1.55)
        } else {
            2.85
        };
        let off_gap = base_off_gap
            .min(one_pass_cap)
            .clamp(0.85, 2.85)
            .min(to_rim_len * 0.72);
        // 微微向球-筐方向偏置（帮助视野兼顾人与球）
        let to_ball_x = handler_xy[0] - my_off_xy[0];
        let to_ball_y = handler_xy[1] - my_off_xy[1];
        let to_ball_len = libm::hypot(to_ball_x, to_ball_y).max(0.2);
        let own_paint_ds = self.state.players[usize::from(roster)].paint_timer_ds;
        let mut stay_xy = [
            (my_off_xy[0] + ux * off_gap * 0.78 + (to_ball_x / to_ball_len) * off_gap * 0.22)
                .clamp(-13.4, 13.4),
            (my_off_xy[1] + uy * off_gap * 0.78 + (to_ball_y / to_ball_len) * off_gap * 0.22)
                .clamp(-7.0, 7.0),
        ];
        if own_paint_ds >= 15
            && self
                .geom
                .footprint_intersects_paint(stay_xy[0], stay_xy[1], attack_dir, 0.0, 0.35)
        {
            let side_y = if my_xy[1] >= 0.0 { 3.05 } else { -3.05 };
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
                | abort_flags::PASS_IN_FLIGHT,
        });

        // 面对突破/内线威胁的弱侧协防三选一博弈！
        let handler_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        let drive_threat = handler_is_driving || handler_dist_rim < 5.2;
        if drive_threat && self.state.ball_in_frontcourt {
            let help_iq = f32::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
            let blk = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
            let my_dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
            let rim_reachability = ((7.5 - my_dist_rim).max(0.0) / 6.0) as f32;
            let threat_intensity = if handler_is_driving {
                0.85_f32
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

            // A. HelpRim（深度协防护框）：护框减损最高，但放空射手与防守三秒违例代价也最高
            let help_rim_xy = [
                (rim_xy.0 - attack_dir * 1.65).clamp(-13.2, 13.2),
                (handler_xy[1] * 0.35).clamp(-2.2, 2.2),
            ];
            let help_rim_benefit =
                0.55 + threat_intensity * 0.52 + rim_reachability * 0.25 + blk * 0.16 + help_iq * 0.12;
            out.push(Affordance {
                kind: IntentKind::HelpRim,
                target_slot: handler_slot as u8,
                target_xy: help_rim_xy,
                expected_value: help_rim_benefit,
                spacing_value: 0.08,
                coach_alignment: coach.rim_protect_priority * 0.24 + coach.help_aggressiveness * 0.14,
                risk_cost: leave_shooter_cost + mem.foul_trouble_caution * 0.12 + def_3s_risk,
                commit_ticks: 4,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });

            // B. StuntRecover（假协防回撤）：站在人球中间点威慑突破，放空代价仅为深度协防的一半
            let stunt_xy = [
                (my_off_xy[0] * 0.55 + handler_xy[0] * 0.45).clamp(-13.3, 13.3),
                (my_off_xy[1] * 0.55 + handler_xy[1] * 0.45).clamp(-6.8, 6.8),
            ];
            let stunt_benefit = 0.62 + threat_intensity * 0.34 + help_iq * 0.14;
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
                    | abort_flags::PASS_IN_FLIGHT,
            });
        }
    }
}
