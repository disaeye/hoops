//! L3 有限视野感知与局内记忆更新（Perception -> WorldBelief & GameMemory）。
//!
//! 严格遵守公开信息边界：
//! - 绝不读取对手教练的战术剧本、防守策略或他人内部 `ActiveIntent`。
//! - 仅从公开可见的场上物理位置、速度、朝向、动作态与球体状态更新个体 `WorldBelief`。
//! - 视野锥内刷新真值（`staleness_ticks = 0`）；视野锥外按速度外推并递增 `staleness_ticks`。

use crate::engine::l3_cognition::harness::{BallBelief, BeliefSlot};
use crate::engine::SimulationEngine;
use crate::enums::{BallState, DribbleStatus, PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

const DT_S: f64 = 0.1;

/// 将角度差归一化到 `[-PI, PI]`。
#[inline]
pub(super) fn wrap_angle(mut a: f64) -> f64 {
    const PI: f64 = core::f64::consts::PI;
    const TWO_PI: f64 = core::f64::consts::TAU;
    while a > PI {
        a -= TWO_PI;
    }
    while a < -PI {
        a += TWO_PI;
    }
    a
}

impl SimulationEngine {
    /// 每个 live tick 更新全部 10 名场上球员的 `WorldBelief` 与公开可见的 `GameMemory`。
    /// 全程固定槽位顺序 `0..10`，0 堆分配、完全确定性。
    pub(in crate::engine) fn update_all_player_beliefs(&mut self) {
        let sim_tick = self.state.sim_tick;
        let poss_id = self.state.possession_id;

        // 1. 收集 10 个场上槽位的公开物理快照（纯栈数组，0 堆分配）
        let mut pub_roster = [ROSTER_IDX_NONE; 10];
        let mut pub_pos = [[0.0_f64; 2]; 10];
        let mut pub_vel = [[0.0_f64; 2]; 10];
        let mut pub_facing = [0.0_f64; 10];
        let mut pub_action = [0u8; 10];
        let mut pub_fouls = [0u8; 10];
        let mut pub_gathered = [false; 10];
        let owner_slot_u8 = self.state.ball.owner_slot.unwrap_or(0xFF);

        for team_idx in 0..2 {
            for pos in 0..5 {
                let slot = team_idx * 5 + pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[pos];
                pub_roster[slot] = r;
                if r != ROSTER_IDX_NONE {
                    let p = &self.state.players[usize::from(r)];
                    pub_pos[slot] = [p.x_m, p.y_m];
                    pub_vel[slot] = [p.vx_m_s, p.vy_m_s];
                    pub_facing[slot] = p.facing_rad;
                    pub_action[slot] = p.action_state as u8;
                    pub_fouls[slot] = p.personal_fouls;
                    pub_gathered[slot] = p.footwork.dribble_status == DribbleStatus::Gathered;
                }
            }
        }

        let ball_pos = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        let ball_vel = [self.state.ball.velocity_m_s[0], self.state.ball.velocity_m_s[1]];
        let ball_in_flight = matches!(
            self.state.ball.ball_state,
            BallState::PassFlight | BallState::ShotFlight
        );
        let ball_is_shot = self.state.ball.ball_state == BallState::ShotFlight;
        let foul_limit = self.ruleset.fouls.foul_out_limit.max(1) as f32;
        let belief_bounds = self.geom.playable_bounds(0.0);

        // 2. 逐个球员按有限视野锥更新 WorldBelief
        for slot in 0..10 {
            let r = pub_roster[slot];
            if r == ROSTER_IDX_NONE {
                self.player_harnesses[slot].roster_idx = ROSTER_IDX_NONE;
                continue;
            }
            if self.player_harnesses[slot].roster_idx != r {
                self.player_harnesses[slot].reset_for_roster(r, poss_id);
            }

            let team_idx = slot / 5;
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let vision_norm = f64::from(snap.attributes[AttrIdx::PassVision]) / 99.0;
            let help_iq_norm = f64::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
            let iq = (0.5 * vision_norm + 0.5 * help_iq_norm).clamp(0.25, 1.0);

            // 视野半角：基础 ~1.45 rad (83°)，高球商可扩展至 ~2.05 rad (117°)
            let half_fov_rad = 1.45 + 0.60 * iq;
            // 外推速度保留系数：高球商球员外推更准确、衰减更慢
            let extrap_decay = 0.78 + 0.16 * iq;
            let my_pos = pub_pos[slot];
            let my_facing = pub_facing[slot];

            let harness = &mut self.player_harnesses[slot];
            let is_fresh_belief = harness.belief.last_update_tick == 0;

            // 更新犯规谨慎度（公开个人犯规数）
            let fouls = pub_fouls[slot] as f32;
            let caution = if fouls + 1.0 >= foul_limit {
                0.85
            } else if fouls + 2.0 >= foul_limit {
                0.50
            } else if fouls >= 3.0 && self.state.quarter <= 2 {
                0.45
            } else {
                (fouls / foul_limit) * 0.25
            };
            harness.memory.foul_trouble_caution = caution.clamp(0.0, 0.95);

            // 先判定球体是否可见（供视野外槽位消除双持球人矛盾，同时仍绝不偷读不可见球的 owner_slot_u8）
            let bdx = ball_pos[0] - my_pos[0];
            let bdy = ball_pos[1] - my_pos[1];
            let bdist = libm::hypot(bdx, bdy);
            let bang = libm::fabs(wrap_angle(libm::atan2(bdy, bdx) - my_facing));
            let ball_visible = owner_slot_u8 == slot as u8
                || bdist <= 3.0
                || bang <= (half_fov_rad + 0.45)
                || ball_in_flight;

            // 更新对 10 名球员的感知槽位
            for target in 0..10 {
                if pub_roster[target] == ROSTER_IDX_NONE {
                    harness.belief.actors[target].active = false;
                    harness.belief.actors[target].visible = false;
                    continue;
                }
                if target == slot {
                    // 自身本体感觉永远精确可见
                    harness.belief.actors[target] = BeliefSlot {
                        pos_xy: pub_pos[target],
                        vel_xy: pub_vel[target],
                        facing_rad: pub_facing[target],
                        staleness_ticks: 0,
                        visible: true,
                        active: true,
                        has_ball: owner_slot_u8 == target as u8,
                        dribble_gathered: pub_gathered[target],
                        action_cue: pub_action[target],
                    };
                    continue;
                }

                let dx = pub_pos[target][0] - my_pos[0];
                let dy = pub_pos[target][1] - my_pos[1];
                let dist = libm::hypot(dx, dy);
                let angle_to = libm::atan2(dy, dx);
                let ang_err = libm::fabs(wrap_angle(angle_to - my_facing));

                // 周边近距离身体感知（< 1.8m）或视野锥内（< 22m 且在半角内）视为可见；
                // 检查简单遮挡：若有第三人紧密挡在视线正中间（距自己 > 0.6m 且横向偏移 < 0.32m），缩小有效视野
                let mut occluded = false;
                if dist > 2.6 && ang_err <= half_fov_rad {
                    let inv_d = 1.0 / dist;
                    let ux = dx * inv_d;
                    let uy = dy * inv_d;
                    for occ in 0..10 {
                        if occ == slot || occ == target || pub_roster[occ] == ROSTER_IDX_NONE {
                            continue;
                        }
                        let ox = pub_pos[occ][0] - my_pos[0];
                        let oy = pub_pos[occ][1] - my_pos[1];
                        let proj = ox * ux + oy * uy;
                        if proj > 0.6 && proj < dist - 0.6 {
                            let perp = libm::fabs(ox * uy - oy * ux);
                            if perp < 0.30 {
                                occluded = true;
                                break;
                            }
                        }
                    }
                }

                let in_vision = !occluded
                    && (dist <= 1.85 || (ang_err <= half_fov_rad && dist <= 20.0 + 8.0 * iq));

                if in_vision || is_fresh_belief {
                    harness.belief.actors[target] = BeliefSlot {
                        pos_xy: pub_pos[target],
                        vel_xy: pub_vel[target],
                        facing_rad: pub_facing[target],
                        staleness_ticks: 0,
                        visible: in_vision,
                        active: true,
                        has_ball: owner_slot_u8 == target as u8,
                        dribble_gathered: pub_gathered[target],
                        action_cue: pub_action[target],
                    };
                } else {
                    // 视野外：按速度外推，并递增 staleness_ticks
                    let prev = &mut harness.belief.actors[target];
                    let (cx, cy) = belief_bounds.clamp(
                        prev.pos_xy[0] + prev.vel_xy[0] * DT_S,
                        prev.pos_xy[1] + prev.vel_xy[1] * DT_S,
                    );
                    prev.pos_xy[0] = cx;
                    prev.pos_xy[1] = cy;
                    prev.vel_xy[0] *= extrap_decay;
                    prev.vel_xy[1] *= extrap_decay;
                    prev.staleness_ticks = prev.staleness_ticks.saturating_add(1);
                    prev.visible = false;
                    prev.active = true;
                    // 严格局部观测：若球可见且明确在他人手中则直接清零旧持球信念，避免双持球人矛盾；否则仅保留 2 拍自然衰减
                    if ball_visible && owner_slot_u8 != target as u8 {
                        prev.has_ball = false;
                    } else {
                        prev.has_ball = prev.has_ball && prev.staleness_ticks <= 2;
                    }
                }
            }

            // 更新球体感知信念（球几乎总是被场上球员通过视觉或声音追踪，但在完全背对远距离时仍有轻微延迟）

            if ball_visible || is_fresh_belief {
                harness.belief.ball = BallBelief {
                    pos_xy: ball_pos,
                    vel_xy: ball_vel,
                    owner_slot: owner_slot_u8,
                    in_flight: ball_in_flight,
                    is_shot: ball_is_shot,
                    staleness_ticks: 0,
                    visible: ball_visible,
                };
            } else {
                let bb = &mut harness.belief.ball;
                let (bx, by) = belief_bounds.clamp(
                    bb.pos_xy[0] + bb.vel_xy[0] * DT_S,
                    bb.pos_xy[1] + bb.vel_xy[1] * DT_S,
                );
                bb.pos_xy[0] = bx;
                bb.pos_xy[1] = by;
                bb.staleness_ticks = bb.staleness_ticks.saturating_add(1);
                bb.visible = false;
            }
            harness.belief.last_update_tick = sim_tick;

            // 若自身为持球人，从公开物理观测更新夹击频率与挡拆绕下/换防观察
            if owner_slot_u8 == slot as u8 {
                let opp_team = 1 - team_idx;
                let mut close_defs = 0u8;
                for d_pos in 0..5 {
                    let d_slot = opp_team * 5 + d_pos;
                    if harness.belief.actors[d_slot].active {
                        let d = libm::hypot(
                            harness.belief.actors[d_slot].pos_xy[0] - my_pos[0],
                            harness.belief.actors[d_slot].pos_xy[1] - my_pos[1],
                        );
                        if d < 1.85 {
                            close_defs += 1;
                        }
                    }
                }
                let double_sample = if close_defs >= 2 { 1.0f32 } else { 0.0f32 };
                harness.memory.double_team_freq_ema =
                    harness.memory.double_team_freq_ema * 0.96 + double_sample * 0.04;

                // 观察公开的掩护后防守走位（是否绕下）：当有队友正在设掩护时检查最近防守人是否沉在掩护后方
                let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
                let rim_xy = self.geom.rim_xy(attack_dir);
                for t_pos in 0..5 {
                    let t_slot = team_idx * 5 + t_pos;
                    if t_slot == slot || !harness.belief.actors[t_slot].active {
                        continue;
                    }
                    if harness.belief.actors[t_slot].action_cue
                        == PlayerActionState::SetScreen as u8
                    {
                        let s_xy = harness.belief.actors[t_slot].pos_xy;
                        if libm::hypot(s_xy[0] - my_pos[0], s_xy[1] - my_pos[1]) < 2.8 {
                            // 找最近防守人看其是否处于掩护与篮筐之间（公开可见的绕下/沉退形态）
                            let mut nearest_d = f64::INFINITY;
                            let mut nearest_xy = [0.0, 0.0];
                            for d_pos in 0..5 {
                                let d_slot = opp_team * 5 + d_pos;
                                if !harness.belief.actors[d_slot].active {
                                    continue;
                                }
                                let dxy = harness.belief.actors[d_slot].pos_xy;
                                let d = libm::hypot(dxy[0] - my_pos[0], dxy[1] - my_pos[1]);
                                if d < nearest_d {
                                    nearest_d = d;
                                    nearest_xy = dxy;
                                }
                            }
                            let new_pnr_event = poss_id != harness.memory.last_pnr_obs_possession_id
                                || sim_tick.saturating_sub(harness.memory.last_pnr_obs_tick) >= 25;
                            if nearest_d < 5.0 && new_pnr_event {
                                let d_rim_def =
                                    libm::hypot(nearest_xy[0] - rim_xy.0, nearest_xy[1] - rim_xy.1);
                                let d_rim_scr =
                                    libm::hypot(s_xy[0] - rim_xy.0, s_xy[1] - rim_xy.1);
                                let went_under = d_rim_def + 0.35 < d_rim_scr && nearest_d > 1.75;
                                // 公开检测换防/错位：遍历全部实际防守人，基于真实体型/速度与能力差异识别错位贴防（零位置号假定）
                                let my_h = snap.physical.height_cm as f32;
                                let my_w = snap.physical.weight_kg as f32;
                                let my_spd = f32::from(snap.attributes[AttrIdx::TopSpeed]);
                                let mut mismatch_switched = false;
                                for d_pos in 0..5 {
                                    let d_slot = opp_team * 5 + d_pos;
                                    if !harness.belief.actors[d_slot].active {
                                        continue;
                                    }
                                    let d_roster = pub_roster[d_slot];
                                    if d_roster == ROSTER_IDX_NONE {
                                        continue;
                                    }
                                    let dxy = harness.belief.actors[d_slot].pos_xy;
                                    if libm::hypot(dxy[0] - my_pos[0], dxy[1] - my_pos[1]) < 1.75 {
                                        let d_snap = &self.teams[opp_team].players[usize::from(d_roster) % 15];
                                        let dh = d_snap.physical.height_cm as f32 - my_h;
                                        let dw = d_snap.physical.weight_kg as f32 - my_w;
                                        let d_lat = f32::from(d_snap.attributes[AttrIdx::LateralAgility]);
                                        let d_spd = f32::from(d_snap.attributes[AttrIdx::TopSpeed]);
                                        let big_on_small = (dh >= 8.0 || dw >= 10.0)
                                            && (my_spd - d_spd >= 6.0 || my_spd - d_lat >= 8.0);
                                        let small_on_big = dh <= -8.0 || dw <= -10.0;
                                        if big_on_small || small_on_big {
                                            mismatch_switched = true;
                                            break;
                                        }
                                    }
                                }
                                let under_val = if went_under { 1.0f32 } else { 0.0f32 };
                                let switch_val = if mismatch_switched { 1.0f32 } else { 0.0f32 };
                                harness.memory.opp_pnr_under_ema =
                                    harness.memory.opp_pnr_under_ema * 0.78 + under_val * 0.22;
                                harness.memory.opp_pnr_switch_ema =
                                    harness.memory.opp_pnr_switch_ema * 0.78 + switch_val * 0.22;
                                if went_under {
                                    harness.memory.pnr_under_streak =
                                        harness.memory.pnr_under_streak.saturating_add(1);
                                } else {
                                    harness.memory.pnr_under_streak = 0;
                                }
                                harness.memory.last_pnr_obs_possession_id = poss_id;
                                harness.memory.last_pnr_obs_tick = sim_tick;
                            }
                        }
                    }
                }
            }
        }
    }

    /// 公开投篮结果发生后更新相关球员的 `GameMemory`（射手热度与自身节奏）。
    pub(in crate::engine) fn record_shot_outcome_in_memory(
        &mut self,
        off_idx: usize,
        shooter_roster: u8,
        is_three: bool,
        made: bool,
    ) {
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let Some(shooter_pos) = lineup.iter().position(|&r| r == shooter_roster) else {
            return;
        };
        let shooter_slot = off_idx * 5 + shooter_pos;
        let sample = if made { 1.0f32 } else { 0.0f32 };

        // 1. 射手自身节奏 EMA（覆盖全部运动战出手：篮下/中投/三分）
        let own = &mut self.player_harnesses[shooter_slot].memory.own_shot_rhythm_ema;
        let own_alpha = if is_three { 0.28f32 } else { 0.20f32 };
        *own = *own * (1.0 - own_alpha) + sample * own_alpha;

        // 2. 防守方全部 5 名球员公开目睹了这次投篮结果，更新对应槽位的外线热度记忆
        let def_idx = 1 - off_idx;
        let alpha = if is_three { 0.32f32 } else { 0.12f32 };
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let hot = &mut self.player_harnesses[d_slot].memory.shooter_hot_ema[shooter_pos];
            *hot = *hot * (1.0 - alpha) + sample * alpha;
        }
    }

    /// 公开事件发生时（球权变化/传球/投篮），唤醒符合 `abort_mask` 的球员进行即时重评估。
    pub(in crate::engine) fn interrupt_harnesses_on_world_event(&mut self, event_mask: u16) {
        let tick = self.state.sim_tick;
        for h in &mut self.player_harnesses {
            if (h.intent.abort_mask & event_mask) != 0 {
                h.next_decision_tick = tick;
                h.intent.commit_ticks = 0;
            }
        }
    }

    /// 定向唤醒单个槽位（如抵达目标点、主防人失位让出通道、局部掩护接触）。
    pub(in crate::engine) fn interrupt_harness_slot_on_world_event(
        &mut self,
        slot: usize,
        event_mask: u16,
    ) {
        if let Some(h) = self.player_harnesses.get_mut(slot) {
            if (h.intent.abort_mask & event_mask) != 0 {
                h.next_decision_tick = self.state.sim_tick;
                h.intent.commit_ticks = 0;
            }
        }
    }
}
