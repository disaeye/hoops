//! L3 无球进攻可供性生成（M38 单一货币 EPV 版：MeetPass / CrashBoard / TransitionBack / Cut / SetScreen / PopOut / Relocate / HoldSpace）。
//!
//! 严格与 `on_ball.rs` 共享同一客观货币（预期得分 `pts`）：
//! - `expected_value`: 前向推演的球队期望得分贡献（基于 `BASE_POSS_EPV`、`BASE_OREB_RATE`、`clock_reset_value` 与 `eval_belief_shot_epv`）。
//! - `spacing_value`: 恒为 `0.0`（空间价值已内化于目标位置的预期投篮/传球 EPV 与走廊遮挡折损）。
//! - `coach_alignment`: 默认 `0.0`（仅在己方 `CoachIntent` 为 `SplitAction`/`HornsAction` 时对无球掩护给予克制先验对齐，阵型仍由战术槽位几何约束与全队空间外部性 EPV 自然涌现）。
//! - `risk_cost`: 严格表示物理/规则层面可量化的失误、时间消耗或退防失分风险（单位：分）。

use super::shared::{
    clock_reset_value, compute_paint_tap_out_xy, eval_belief_shot_epv, in_drive_corridor,
    is_in_corner_trap, is_shooting_action_cue, kinematic_arrival_time_s,
    sample_reachable_velocity_disk, screen_detour_m, screener_quality, BASE_OREB_RATE,
    BASE_POSS_EPV,
};
use super::{Affordance, AffordanceSet};
use crate::engine::l1_physics::feasibility;
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::floor_spacing::OFF_BALL_SEPARATE_NEED_M;
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, PublicCue};
use crate::engine::l3_cognition::perception::wrap_angle;
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use crate::physics::PlayableBounds;
use hoops_spec::AttrIdx;

/// 投篮未进后二次进攻期望得分折损系数（反映非即时控制、补篮/转换风险）。
const OREB_EPV_DISCOUNT: f32 = 0.55;


/// 几何路径净空：计算己方无球/持球队友（当前位置与 0.5s 运动学外推位置）到移动线段 start->end 中段的最小距离。
fn teammate_path_clearance_m(
    belief: &crate::WorldBelief,
    off_idx: usize,
    slot: usize,
    start_xy: [f64; 2],
    end_xy: [f64; 2],
) -> f64 {
    teammate_path_clearance_excluding_m(belief, off_idx, slot, None, start_xy, end_xy)
}

fn teammate_path_clearance_excluding_m(
    belief: &crate::WorldBelief,
    off_idx: usize,
    slot: usize,
    exempt_slot: Option<usize>,
    start_xy: [f64; 2],
    end_xy: [f64; 2],
) -> f64 {
    let sx = end_xy[0] - start_xy[0];
    let sy = end_xy[1] - start_xy[1];
    let seg_len = libm::hypot(sx, sy);
    if seg_len <= 1.0 {
        return 99.0;
    }
    let ux = sx / seg_len;
    let uy = sy / seg_len;
    let mut min_perp = 99.0_f64;
    for t_pos in 0..5 {
        let t_slot = off_idx * 5 + t_pos;
        if t_slot == slot || exempt_slot == Some(t_slot) || !belief.actors[t_slot].active {
            continue;
        }
        let ts = &belief.actors[t_slot];
        for pt in [
            ts.pos_xy,
            [
                ts.pos_xy[0] + ts.vel_xy[0] * 0.50,
                ts.pos_xy[1] + ts.vel_xy[1] * 0.50,
            ],
        ] {
            let vx = pt[0] - start_xy[0];
            let vy = pt[1] - start_xy[1];
            let proj = vx * ux + vy * uy;
            if proj > 0.35 && proj < seg_len - 0.25 {
                let perp = libm::fabs(vx * uy - vy * ux);
                if perp < min_perp {
                    min_perp = perp;
                }
            }
        }
    }
    min_perp
}


/// 非掩护态无球进攻队友排斥势能作用半径（米），严格 180° 主客场对称。
pub(super) const OFF_BALL_CROWD_REPULSION_RADIUS_M: f64 = 1.8;

/// 判断某无球进攻球员是否处于掩护态（正在设掩护或发出掩护协同信号）。
#[inline]
pub(super) fn is_off_ball_actor_screening(
    belief: &crate::engine::l3_cognition::harness::WorldBelief,
    slot: usize,
) -> bool {
    let a = &belief.actors[slot];
    a.action_cue == PlayerActionState::SetScreen as u8
        || a.signal_cue == crate::engine::l3_cognition::harness::PublicCue::BallScreen as u8
        || a.signal_cue == crate::engine::l3_cognition::harness::PublicCue::OffBallScreen as u8
}

/// 计算候选坐标相对非掩护态进攻队友（间距 `< 1.8m`）的平滑二次排斥势能（严格 180° 对称，0-alloc）。
#[inline]
pub(super) fn eval_non_screening_repulsion_potential(
    cand_xy: [f64; 2],
    my_slot: usize,
    off_idx: usize,
    belief: &crate::engine::l3_cognition::harness::WorldBelief,
    my_is_screening: bool,
) -> (f32, f64) {
    if my_is_screening {
        return (0.0, 99.0);
    }
    let mut pot = 0.0_f32;
    let mut min_d = 99.0_f64;
    for t_pos in 0..5 {
        let t_slot = off_idx * 5 + t_pos;
        if t_slot == my_slot || !belief.actors[t_slot].active {
            continue;
        }
        if is_off_ball_actor_screening(belief, t_slot) {
            continue;
        }
        let ts = &belief.actors[t_slot];
        let d_now = libm::hypot(cand_xy[0] - ts.pos_xy[0], cand_xy[1] - ts.pos_xy[1]);
        let fut_x = ts.pos_xy[0] + ts.vel_xy[0] * 0.35;
        let fut_y = ts.pos_xy[1] + ts.vel_xy[1] * 0.35;
        let d_eff = d_now.min(libm::hypot(cand_xy[0] - fut_x, cand_xy[1] - fut_y));
        if d_eff < min_d {
            min_d = d_eff;
        }
        let eff_r = if ts.has_ball { 2.35 } else { OFF_BALL_CROWD_REPULSION_RADIUS_M };
        if d_eff < eff_r {
            let u = ((eff_r - d_eff) / eff_r) as f32;
            pot += u * u * if ts.has_ball { 3.80 } else { 3.40 };
        }
    }
    (pot.min(3.20), min_d)
}

/// 计算当前位置受非掩护态进攻队友（间距 `< 1.8m`）排斥势能负梯度驱动的平滑解围位移向量（严格 180° 对称）。
#[inline]
pub(super) fn compute_non_screening_repulsion_shift(
    my_xy: [f64; 2],
    my_slot: usize,
    off_idx: usize,
    belief: &crate::engine::l3_cognition::harness::WorldBelief,
    my_is_screening: bool,
    attack_dir: f64,
) -> [f64; 2] {
    if my_is_screening {
        return [0.0, 0.0];
    }
    let mut rx = 0.0_f64;
    let mut ry = 0.0_f64;
    for t_pos in 0..5 {
        let t_slot = off_idx * 5 + t_pos;
        if t_slot == my_slot || !belief.actors[t_slot].active {
            continue;
        }
        if is_off_ball_actor_screening(belief, t_slot) {
            continue;
        }
        let ts = &belief.actors[t_slot];
        let dx = my_xy[0] - ts.pos_xy[0];
        let dy = my_xy[1] - ts.pos_xy[1];
        let d = libm::hypot(dx, dy);
        let eff_r = if ts.has_ball { 2.35 } else { OFF_BALL_CROWD_REPULSION_RADIUS_M };
        if d < eff_r {
            let u = (eff_r - d) / eff_r;
            let mag = u * u * if ts.has_ball { 3.40 } else { 3.00 };
            let (ux, uy) = if d > 1.0e-4 {
                (dx / d, dy / d)
            } else {
                let sign = if (my_slot % 5) < (t_slot % 5) { 1.0 } else { -1.0 };
                (attack_dir * 0.70710678 * sign, attack_dir * 0.70710678 * sign)
            };
            rx += ux * mag;
            ry += uy * mag;
        }
    }
    let norm = libm::hypot(rx, ry);
    if norm > 2.2 {
        let s = 2.2 / norm;
        [rx * s, ry * s]
    } else {
        [rx, ry]
    }
}


/// 第一性原理强侧清空（Clear-out）扇形走廊排斥势能（严格 180° 主客场对称）：
/// 当持球人具备显著 1v1 优势对位且无活跃挡拆指令时，持球人到篮筐的突破扇形走廊对无球队友产生平滑排斥，
/// 促使无球队友自动拉开至弱侧 45° 与底角。
#[inline]
pub(super) fn eval_iso_clearout_fan_repulsion(
    cand_xy: [f64; 2],
    handler_xy: [f64; 2],
    rim_xy: (f64, f64),
    clearout_strength: f32,
) -> f32 {
    if clearout_strength <= 0.02 {
        return 0.0;
    }
    let rx = rim_xy.0 - handler_xy[0];
    let ry = rim_xy.1 - handler_xy[1];
    let h_to_rim = libm::hypot(rx, ry);
    if h_to_rim < 1.2 {
        return 0.0;
    }
    let ux = rx / h_to_rim;
    let uy = ry / h_to_rim;
    let vx = cand_xy[0] - handler_xy[0];
    let vy = cand_xy[1] - handler_xy[1];
    let proj = vx * ux + vy * uy;
    if proj < -1.0 || proj > h_to_rim + 1.5 {
        return 0.0;
    }
    let perp = libm::fabs(vx * uy - vy * ux);
    let frac = (proj / h_to_rim).clamp(0.0, 1.0);
    let fan_half_w = 2.2 + 2.0 * frac;
    if perp >= fan_half_w {
        return 0.0;
    }
    let u = ((fan_half_w - perp) / fan_half_w) as f32;
    (u * u * 2.40 * clearout_strength).min(2.80)
}

/// 计算强侧清空（Clear-out）时的弱侧拉开位移向量（严格 180° 主客场对称）。
#[inline]
pub(super) fn compute_iso_clearout_shift(
    my_xy: [f64; 2],
    handler_xy: [f64; 2],
    rim_xy: (f64, f64),
    clearout_strength: f32,
    _attack_dir: f64,
) -> [f64; 2] {
    if clearout_strength <= 0.02 {
        return [0.0, 0.0];
    }
    let pot = eval_iso_clearout_fan_repulsion(my_xy, handler_xy, rim_xy, clearout_strength);
    if pot <= 0.01 {
        return [0.0, 0.0];
    }
    let rx = rim_xy.0 - handler_xy[0];
    let ry = rim_xy.1 - handler_xy[1];
    let h_to_rim = libm::hypot(rx, ry).max(1.0);
    let ux = rx / h_to_rim;
    let uy = ry / h_to_rim;
    // 垂直于突破轴线的法向量 (-uy, ux)，向弱侧（远离持球人一侧）或远离轴线外侧平滑推开
    let nx = -uy;
    let ny = ux;
    let vx = my_xy[0] - handler_xy[0];
    let vy = my_xy[1] - handler_xy[1];
    let signed_perp = vx * nx + vy * ny;
    let weak_sign = if libm::fabs(handler_xy[1]) > 0.6 {
        // 持球人在一侧时，法向指向另一侧（弱侧 45° / 底角）
        if (-handler_xy[1]) * ny >= 0.0 { 1.0 } else { -1.0 }
    } else if libm::fabs(signed_perp) > 0.15 {
        if signed_perp >= 0.0 { 1.0 } else { -1.0 }
    } else {
        // (nx, ny) = (-uy, ux) 已在 180° 旋转变换下自然取反，此处保持常量不变量 1.0 以维持严格 180° 反对称
        1.0
    };
    let mag = (f64::from(pot) * 1.15).clamp(0.4, 2.6);
    [nx * weak_sign * mag, ny * weak_sign * mag]
}

impl SimulationEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn extract_off_ball_affordances(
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
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_xy = belief.actors[slot].pos_xy;
        let nav_bounds = self
            .geom
            .inbounds_nav_bounds_xy(feasibility::NAV_MARGIN_X_M, feasibility::NAV_MARGIN_Y_M);
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let reb_attr = f32::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0;
        let hustle_attr = f32::from(snap.attributes[AttrIdx::Hustle]) / 99.0;
        let vert_attr = f32::from(snap.attributes[AttrIdx::Vertical]) / 99.0;
        let str_attr = f32::from(snap.attributes[AttrIdx::Strength]) / 99.0;
        let height_cm = snap.physical.height_cm as f32;
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let base_v = clock_reset_value(sc_ds);
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let set_halfcourt = adv.def_set_index * (1.0 - adv.clock_urgency);
        let no_adv_against_wall = set_halfcourt
            * (1.0 - adv.on_ball_advantage)
            * (0.45 + 0.55 * adv.rim_protection_index);

        // 传球飞行中：纯基于 BallBelief 物理射线外推主动迎球（MeetPass）
        if self.try_push_off_ball_meet_pass(slot, off_idx, nav_bounds, out) {
            return;
        }

        // 进攻 3 秒规则意识（严格归属 L3 认知而非 L1 强行劫持）：
        // 在禁区停留接近 3 秒时，主动以高球权保全价值切出禁区避免 L2 判罚进攻三秒失误。
        if self.state.players[usize::from(roster)].paint_timer_ds >= 12 {
            let exit_xy = compute_paint_tap_out_xy(&self.geom, nav_bounds, my_xy, attack_dir);
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: exit_xy,
                expected_value: base_v + 0.85,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.01,
                commit_ticks: 3,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
            return;
        }

        // 投篮前摇或球已在投篮飞行中：即刻在 CrashBoard 与 TransitionBack 间按期望得分博弈
        if self.try_push_off_ball_rebound_or_transition(
            slot,
            off_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            reb_attr,
            hustle_attr,
            vert_attr,
            height_cm,
            snap,
            out,
        ) {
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

        // DeadDribble 接应解围：持球人合球遇压时，仅最近一名无球队友向 3.8m 安全接应点切出，保住球权期望
        if has_handler && belief.actors[handler_slot].dribble_gathered {
            let d_to_h = libm::hypot(my_xy[0] - handler_xy[0], my_xy[1] - handler_xy[1]);
            if d_to_h > 3.2 && d_to_h < 8.5 {
                let mut is_closest_outlet = true;
                for o_pos in 0..5 {
                    let o_slot = off_idx * 5 + o_pos;
                    if o_slot == slot || o_slot == handler_slot || !belief.actors[o_slot].active {
                        continue;
                    }
                    let od = libm::hypot(
                        belief.actors[o_slot].pos_xy[0] - handler_xy[0],
                        belief.actors[o_slot].pos_xy[1] - handler_xy[1],
                    );
                    if od + 1e-6 < d_to_h
                        || ((od - d_to_h).abs() <= 1e-6 && (o_slot % 5) < (slot % 5))
                    {
                        is_closest_outlet = false;
                        break;
                    }
                }
                if is_closest_outlet {
                    let dir_x = (my_xy[0] - handler_xy[0]) / d_to_h;
                    let dir_y = (my_xy[1] - handler_xy[1]) / d_to_h;
                    let (bx, by) =
                        nav_bounds.clamp(handler_xy[0] + dir_x * 3.8, handler_xy[1] + dir_y * 3.8);
                    out.push(Affordance {
                        kind: IntentKind::Cut,
                        target_slot: handler_slot as u8,
                        target_xy: [bx, by],
                        expected_value: base_v + 0.14 - ((d_to_h - 3.2) as f32 * 0.03),
                        spacing_value: 0.0,
                        coach_alignment: 0.0,
                        risk_cost: 0.04,
                        commit_ticks: 3,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                }
            }
        }

        // 1. Cut（空切机会）与 V-Cut 外弹（纯物理空间/视线/到达点 EPV 推演）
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

        let ang_def_to_me = libm::atan2(my_xy[1] - my_def_xy[1], my_xy[0] - my_def_xy[0]);
        let def_look_away = libm::fabs(wrap_angle(my_def_facing - ang_def_to_me));
        let was_cutting = harness.intent.kind == IntentKind::Cut;
        let def_turned_head = def_look_away > (if was_cutting { 1.05 } else { 1.18 })
            && my_def_d > (if was_cutting { 1.05 } else { 1.45 });
        let def_overplaying = my_def_d < 1.55
            && libm::hypot(my_def_xy[0] - rim_xy.0, my_def_xy[1] - rim_xy.1) > dist_rim + 0.25;

        let (to_rim_ux, to_rim_uy) = if dist_rim > 0.2 {
            (
                (rim_xy.0 - my_xy[0]) / dist_rim,
                (rim_xy.1 - my_xy[1]) / dist_rim,
            )
        } else {
            (attack_dir, 0.0)
        };
        let def_v_rim = if my_def_slot != 0xFF && belief.actors[usize::from(my_def_slot)].active {
            let ds = &belief.actors[usize::from(my_def_slot)];
            ds.vel_xy[0] * to_rim_ux + ds.vel_xy[1] * to_rim_uy
        } else {
            0.0
        };
        let def_chasing_out = my_def_d < 2.2 && def_v_rim < -1.35;
        let run_speed = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            snap,
        ) * 0.78;
        let def_roster = &self.teams[def_idx].players;
        let def_lineup = &self.state.team_states[def_idx].active_lineup_slots;
        let my_fatigue = crate::rotation::player_fatigue(
            &self.state.players[usize::from(roster)],
            &self.tunables,
        );
        let my_rhythm = self.state.players[usize::from(roster)].rhythm_score
            + self.state.team_states[off_idx].team_momentum * 0.25;

        // V-Cut 外弹：防守人重心正朝篮筐追防时，射手反弹出三分弧顶，直接用目标点 C&S EPV 竞价
        if harness.intent.kind != IntentKind::SetScreen
            && three_attr >= 0.66
            && (3.5..=8.6).contains(&dist_rim)
            && my_def_d < 2.15
            && def_v_rim > 1.35
            && my_xy[0] * attack_dir > 0.2
        {
            let pop_r = self.geom.three_arc_radius_m + 0.35;
            let (pop_x, pop_y) =
                nav_bounds.clamp(rim_xy.0 - to_rim_ux * pop_r, rim_xy.1 - to_rim_uy * pop_r);
            let d_pop = libm::hypot(pop_x - my_xy[0], pop_y - my_xy[1]);
            if d_pop >= 1.15 {
            let dt_pop = (d_pop / run_speed).clamp(0.28, 0.85);
            let sc_after_ds = sc_ds.saturating_sub((dt_pop * 10.0) as u16);
            let facing_pop = libm::atan2(rim_xy.1 - pop_y, rim_xy.0 - pop_x);
            let eval = eval_belief_shot_epv(
                &self.geom,
                &self.tunables,
                &self.badges,
                self.shot_kinematics.as_ref(),
                belief,
                def_lineup,
                def_roster,
                def_idx,
                snap,
                [pop_x, pop_y],
                [0.0, 0.0],
                facing_pop,
                attack_dir,
                true,
                false,
                dt_pop,
                my_fatigue,
                my_rhythm,
                0.12,
                false,
            );
            let p_miss =
                (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
                    .clamp(0.0, 1.0);
            let oreb_ev =
                p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * OREB_EPV_DISCOUNT;
            let pop_mate_min = (0..5)
                .filter_map(|p| {
                    let s = off_idx * 5 + p;
                    if s == slot || !belief.actors[s].active {
                        None
                    } else {
                        Some(libm::hypot(
                            belief.actors[s].pos_xy[0] - pop_x,
                            belief.actors[s].pos_xy[1] - pop_y,
                        ))
                    }
                })
                .fold(99.0_f64, f64::min);
            let pop_path_clr = teammate_path_clearance_m(belief, off_idx, slot, my_xy, [pop_x, pop_y]);
            let pop_eff_min = pop_mate_min.min(pop_path_clr);
            let pop_crowd_pen = if pop_eff_min < 2.6 {
                ((2.6 - pop_eff_min) as f32 * 0.38).min(0.85)
            } else {
                0.0
            };
            let commit_adv = (((def_v_rim - 1.35) / 2.5) as f32).clamp(0.0, 1.0) * 0.12;
            let pop_ev = base_v + 0.55 * (eval.epv_pts + oreb_ev - base_v) + commit_adv - pop_crowd_pen;
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: my_def_slot,
                target_xy: [pop_x, pop_y],
                expected_value: pop_ev,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: (dt_pop as f32) * 0.06,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
            }
        }

        // 检测队友是否正在为我设无球掩护（Pin-Down / Split / Flare）
        let mut offball_screen_xy: Option<[f64; 2]> = None;
        for p in 0..5 {
            let s = off_idx * 5 + p;
            if s == slot || !belief.actors[s].active {
                continue;
            }
            let ts = &belief.actors[s];
            if ts.signal_cue == PublicCue::OffBallScreen as u8
                && ts.signal_target_slot == slot as u8
            {
                offball_screen_xy = Some(ts.pos_xy);
                break;
            }
        }
        let h_dist_rim_cut = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        let handler_in_post_or_elbow = has_handler
            && (belief.actors[handler_slot].action_cue == PlayerActionState::PostBackdown as u8
                || (3.0..=6.8).contains(&h_dist_rim_cut));
        // 纯公开 WorldBelief 观测：若已有无球队友正在高速切向篮筐，则保持外线拉开而非扎堆切入
        let mate_already_cutting = (0..5).any(|p| {
            let s = off_idx * 5 + p;
            if s == slot || s == handler_slot || !belief.actors[s].active {
                return false;
            }
            let tb = &belief.actors[s];
            let rx = rim_xy.0 - tb.pos_xy[0];
            let ry = rim_xy.1 - tb.pos_xy[1];
            let rd = libm::hypot(rx, ry);
            if rd < 0.5 || rd > 7.0 {
                return false;
            }
            let v_to_rim = (tb.vel_xy[0] * rx + tb.vel_xy[1] * ry) / rd;
            v_to_rim > 2.2
        });
        let split_45_cut = handler_in_post_or_elbow
            && !mate_already_cutting
            && my_xy[0] * attack_dir > 0.5
            && libm::fabs(my_xy[1]) <= 5.2
            && (4.2..=8.4).contains(&dist_rim)
            && (my_def_d > 1.65 || def_turned_head || def_overplaying);
        let weak_side_drive_cut = has_handler
            && handler_is_driving
            && h_dist_rim_cut < 5.6
            && (my_xy[1] * handler_xy[1] < -0.5)
            && my_def_d > 1.85;

        if harness.intent.kind != IntentKind::SetScreen
            && dist_rim > 2.6
            && dist_rim < 9.5
            && (paint_crowd <= 1 || offball_screen_xy.is_some())
            && (def_turned_head
                || def_overplaying
                || def_chasing_out
                || offball_screen_xy.is_some()
                || split_45_cut
                || weak_side_drive_cut)
        {
            let (cut_x, cut_y) = if let Some(sxy) = offball_screen_xy {
                if three_attr >= 0.74 {
                    let y_sgn = if sxy[1] > 1.0e-6 {
                        1.0
                    } else if sxy[1] < -1.0e-6 {
                        -1.0
                    } else {
                        attack_dir
                    };
                    nav_bounds.clamp(
                        rim_xy.0 - attack_dir * (self.geom.three_arc_radius_m + 0.35),
                        (sxy[1] - y_sgn * 1.35)
                            .clamp(-nav_bounds.max_y + 0.6, nav_bounds.max_y - 0.6),
                    )
                } else {
                    nav_bounds.clamp(
                        rim_xy.0 - attack_dir * 1.55,
                        (sxy[1] * 0.30).clamp(-1.8, 1.8),
                    )
                }
            } else {
                nav_bounds.clamp(
                    rim_xy.0 - attack_dir * 1.45,
                    (my_xy[1] * 0.22).clamp(-1.8, 1.8),
                )
            };
            let cut_target = [cut_x, cut_y];
            let d_cut = libm::hypot(cut_x - my_xy[0], cut_y - my_xy[1]);
            let dt_cut = (d_cut / run_speed).clamp(0.32, 0.85);
            let sc_after_ds = sc_ds.saturating_sub((dt_cut * 10.0) as u16);
            let facing_cut = libm::atan2(rim_xy.1 - cut_y, rim_xy.0 - cut_x);
            // 当防守人失位/视线偏离/绕无球掩护时，防守闭合延迟增大（物理窗口效应，而非硬编码加分）
            let effective_horizon =
                if def_turned_head || def_overplaying || offball_screen_xy.is_some() {
                    (dt_cut * 0.55).clamp(0.18, 0.50)
                } else {
                    dt_cut
                };
            let eval = eval_belief_shot_epv(
                &self.geom,
                &self.tunables,
                &self.badges,
                self.shot_kinematics.as_ref(),
                belief,
                def_lineup,
                def_roster,
                def_idx,
                snap,
                cut_target,
                [0.0, 0.0],
                facing_cut,
                attack_dir,
                true,
                false,
                effective_horizon,
                my_fatigue,
                my_rhythm,
                0.12,
                false,
            );
            let p_miss =
                (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
                    .clamp(0.0, 1.0);
            let oreb_ev =
                p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * OREB_EPV_DISCOUNT;
            let crowd_risk = if offball_screen_xy.is_some() {
                0.06
            } else {
                (paint_crowd as f32) * 0.14
            };
            let cut_mate_min = (0..5)
                .filter_map(|p| {
                    let s = off_idx * 5 + p;
                    if s == slot || !belief.actors[s].active {
                        None
                    } else {
                        Some(libm::hypot(
                            belief.actors[s].pos_xy[0] - cut_target[0],
                            belief.actors[s].pos_xy[1] - cut_target[1],
                        ))
                    }
                })
                .fold(99.0_f64, f64::min);
            let cut_path_clr = teammate_path_clearance_m(belief, off_idx, slot, my_xy, cut_target);
            let cut_eff_min = cut_mate_min.min(cut_path_clr);
            let cut_crowd_pen = if cut_eff_min < 2.4 {
                ((2.4 - cut_eff_min) as f32 * 0.42).min(0.90)
            } else {
                0.0
            };
            // 与 HoldSpace (p_touch=0.28) 统一货币：仅在存在真实防守失位/回头/无球掩护窗口时具备更高接球概率，避免无窗口盲切
            let cut_p_touch = if def_turned_head || def_overplaying || offball_screen_xy.is_some() {
                0.42_f32
            } else {
                0.28_f32
            };
            let cut_ev = base_v + cut_p_touch * (eval.epv_pts + oreb_ev - base_v) - cut_crowd_pen;
            let cut_commit = ((dt_cut * 10.0).ceil() as u8).clamp(7, 12);
            out.push(Affordance {
                kind: IntentKind::Cut,
                target_slot: my_def_slot,
                target_xy: cut_target,
                expected_value: cut_ev,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.08 + crowd_risk + (dt_cut as f32) * 0.08,
                commit_ticks: cut_commit,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 2 & 3. SetScreen（主动设障）、掩护后 Roll/PopOut 与非掩护态 PopOut（单一货币 EPV）
        let screen_completed = self.push_off_ball_screen_and_pop(
            slot,
            roster,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            handler_slot,
            has_handler,
            handler_xy,
            handler_is_driving,
            paint_crowd,
            three_attr,
            str_attr,
            height_cm,
            sc_ds,
            base_v,
            adv.clock_urgency,
            no_adv_against_wall,
            my_fatigue,
            out,
        );

        // 3.5. 通用编译战术原语无球执行（PostSeal / Dho / OffBallScreen 受益人借掩护切出 / GhostSlip，纯 WorldBelief 驱动、零逐战术硬编码）
        self.push_tactical_primitive_affordances(
            slot,
            off_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            handler_slot,
            has_handler,
            handler_xy,
            three_attr,
            sc_ds,
            base_v,
            screen_completed,
            out,
        );

        // 4 & 5. 共享空间文法（4! 互斥几何槽位）+ 单一货币 EPV 落位评估 Relocate 与 HoldSpace
        self.push_off_ball_spacing_and_hold(
            slot,
            roster,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            handler_slot,
            has_handler,
            handler_xy,
            handler_is_driving,
            nearest_mate_d,
            nearest_mate_xy,
            three_attr,
            sc_ds,
            base_v,
            my_fatigue,
            screen_completed,
            out,
        );

        let my_is_screening = self.player_harnesses[slot].intent.kind == IntentKind::SetScreen
            || is_off_ball_actor_screening(&self.player_harnesses[slot].belief, slot);
        let read = self.offensive_read_context(off_idx, slot, sc_ds);
        for affordance in &mut out.items[..out.len] {
            if !my_is_screening && affordance.kind != IntentKind::SetScreen {
                let eval_pt = if affordance.kind == IntentKind::HoldSpace {
                    my_xy
                } else {
                    affordance.target_xy
                };
                let (rep_pot, _) = eval_non_screening_repulsion_potential(
                    eval_pt,
                    slot,
                    off_idx,
                    &self.player_harnesses[slot].belief,
                    false,
                );
                affordance.risk_cost += rep_pot * 0.65;
            }
            affordance.expected_value += match affordance.kind {
                IntentKind::Cut => read.bias.weakside_cut_bias + read.action_cut_bias,
                IntentKind::PopOut => read.bias.pop_out_bias + read.action_pop_bias,
                IntentKind::SetScreen => read.action_screen_bias * 0.5,
                IntentKind::Relocate | IntentKind::HoldSpace => read.bias.swing_reset_bias,
                _ => 0.0,
            };
        }
    }

    fn try_push_off_ball_meet_pass(
        &self,
        slot: usize,
        off_idx: usize,
        nav_bounds: PlayableBounds,
        out: &mut AffordanceSet,
    ) -> bool {
        let belief = &self.player_harnesses[slot].belief;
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
                        // 接住来球防止直接失误：保住己方回合(+BASE_POSS_EPV)且避免对手转换(-BASE_POSS_EPV)
                        expected_value: BASE_POSS_EPV * 2.0,
                        spacing_value: 0.0,
                        coach_alignment: 0.0,
                        risk_cost: 0.0,
                        commit_ticks: 2,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::SHOT_RELEASED,
                    });
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn try_push_off_ball_rebound_or_transition(
        &self,
        slot: usize,
        off_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        dist_rim: f64,
        reb_attr: f32,
        hustle_attr: f32,
        vert_attr: f32,
        height_cm: f32,
        snap: &crate::config_ir::CompiledPlayerSnapshot,
        out: &mut AffordanceSet,
    ) -> bool {
        let belief = &self.player_harnesses[slot].belief;
        let mut shooter_slot_opt: Option<usize> = None;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            if is_shooting_action_cue(belief.actors[t_slot].action_cue) {
                shooter_slot_opt = Some(t_slot);
                break;
            }
        }
        let is_rebound_scramble = self.state.game_phase == crate::enums::GamePhase::ReboundScramble;
        if !(belief.ball.is_shot || is_rebound_scramble || shooter_slot_opt.is_some()) {
            return false;
        }
        let shooter_y = shooter_slot_opt
            .map(|s| belief.actors[s].pos_xy[1])
            .unwrap_or(belief.ball.pos_xy[1]);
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
            if t_slot == slot || Some(t_slot) == shooter_slot_opt || !belief.actors[t_slot].active {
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
        let (crash_x, crash_y) = nav_bounds.clamp(rim_xy.0 - attack_dir * 1.55, crash_side * 1.55);

        // 纯物理抢板期望 vs 转换退防挽回失分期望（均以 BASE_POSS_EPV 计价，零角色表）
        let glass_skill = reb_attr * 0.56 + hustle_attr * 0.24 + vert_attr * 0.20;
        let reach_factor = ((7.5 - dist_rim).max(0.0) as f32 / 6.0).clamp(0.0, 1.0);
        let crowd_decay = match mates_near_glass {
            0 => 1.0,
            1 => 0.65,
            _ => 0.22,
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
        // 可观测物理卡位劣势：若已有防守人卡在自己与篮筐之间，冲抢前场板的实际成功概率显著下降，促使外线优先退防
        let def_idx = 1 - off_idx;
        let boxed_out_by_def = (0..5).any(|d_pos| {
            let ds = &belief.actors[def_idx * 5 + d_pos];
            ds.active
                && crate::physics::shot::wedged_between_ball_and_rebounder(
                    (my_xy[0], my_xy[1]),
                    (ds.pos_xy[0], ds.pos_xy[1]),
                    rim_xy,
                )
        });
        let boxout_epv_scale = if boxed_out_by_def { 0.52 } else { 1.0 };
        let p_oreb_win =
            (0.14 + glass_skill * 0.36 + reach_factor * 0.24) * crowd_decay * boxout_epv_scale;
        let crash_ev = if loose_going_oob_off_opp {
            0.0
        } else {
            p_oreb_win * BASE_POSS_EPV
        };

        let blk_attr = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
        let rim_anchor =
            (blk_attr * 0.55 + ((height_cm - 190.0) / 30.0).clamp(0.0, 1.0) * 0.45).clamp(0.0, 1.0);
        let back_dist_factor = ((dist_rim - 3.6).max(0.0) as f32 / 5.5).clamp(0.0, 1.0);
        let p_prevent_transition =
            (0.20 + back_dist_factor * 0.28 + (1.0 - glass_skill) * 0.16).clamp(0.10, 0.72);
        let back_ev = p_prevent_transition * BASE_POSS_EPV;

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
            spacing_value: 0.0,
            coach_alignment: 0.0,
            // 冲板未抢到时的快攻失位风险
            risk_cost: (1.0 - p_oreb_win) * 0.12,
            commit_ticks: 8,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
        });
        out.push(Affordance {
            kind: IntentKind::TransitionBack,
            target_slot: 0xFF,
            target_xy: [back_x, back_y],
            expected_value: back_ev,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.0,
            commit_ticks: 6,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::ARRIVED_TARGET,
        });
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn push_off_ball_screen_and_pop(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        dist_rim: f64,
        handler_slot: usize,
        has_handler: bool,
        handler_xy: [f64; 2],
        handler_is_driving: bool,
        paint_crowd: usize,
        three_attr: f32,
        _str_attr: f32,
        _height_cm: f32,
        sc_ds: u16,
        base_v: f32,
        clock_urgency: f32,
        no_adv_against_wall: f32,
        my_fatigue: f64,
        out: &mut AffordanceSet,
    ) -> bool {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let def_roster = &self.teams[def_idx].players;
        let def_lineup = &self.state.team_states[def_idx].active_lineup_slots;
        let run_speed = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            snap,
        ) * 0.78;
        let my_rhythm = self.state.players[usize::from(roster)].rhythm_score
            + self.state.team_states[off_idx].team_momentum * 0.25;

        let was_screening = harness.intent.kind == IntentKind::SetScreen;
        let dist_to_handler = libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]);
        let h_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);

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
        // 球星强侧单打清空：若持球人具备显著 1v1 错位优势或进入 < 7s 残局且未呼唤掩护，
        // 非掩护状态无球人不再主动上提设掩护，避免把协防人带到球星身边破坏单打清空空间。
        if has_handler
            && !was_screening
            && self.active_step_ball_screen(off_idx).is_none()
            && belief.actors[handler_slot].signal_cue != PublicCue::BallScreen as u8
        {
            let hr = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            if hr != ROSTER_IDX_NONE {
                let mut best_d_pos = 0xFFusize;
                let mut best_d = 99.0_f64;
                for d_pos in 0..5 {
                    let ds = def_idx * 5 + d_pos;
                    if belief.actors[ds].active {
                        let d = libm::hypot(
                            belief.actors[ds].pos_xy[0] - handler_xy[0],
                            belief.actors[ds].pos_xy[1] - handler_xy[1],
                        );
                        if d < best_d {
                            best_d = d;
                            best_d_pos = d_pos;
                        }
                    }
                }
                if best_d_pos < 5 {
                    let dr = self.state.team_states[def_idx].active_lineup_slots[best_d_pos];
                    if dr != ROSTER_IDX_NONE {
                        let iso_adv = super::shared::eval_iso_matchup_advantage(
                            &self.teams[off_idx].players[usize::from(hr) % 15],
                            &self.teams[def_idx].players[usize::from(dr) % 15],
                        );
                        let late_w = ((70.0 - f32::from(sc_ds)) / 50.0).clamp(0.0, 1.0);
                        let iso_clear = ((iso_adv - 0.18).max(0.0) * 1.45
                            + late_w * (iso_adv + 0.12).max(0.0) * 0.90)
                            .clamp(0.0, 1.0);
                        if iso_clear > 0.45 {
                            return false;
                        }
                    }
                }
            }
        }
        let is_holding_screen =
            self.state.players[usize::from(roster)].action_state == PlayerActionState::SetScreen;
        let is_offball_screen =
            was_screening && has_handler && harness.intent.target_slot != handler_slot as u8;
        let own_screen_contacted =
            self.state.players[usize::from(roster)].contact_recovery_ticks > 0
                || self.state.slot_contact_timer_ds[slot] > 0;
        let held_long_enough = if is_offball_screen {
            is_holding_screen
                && (own_screen_contacted
                    || harness.intent.elapsed_ticks >= harness.intent.commit_ticks.max(6))
        } else {
            is_holding_screen
                && (self.state.screen_ready_ticks[off_idx] >= 6
                    || harness.intent.elapsed_ticks >= 30)
        };
        let screen_contacted = self.state.play_screen_contact_ds[off_idx] >= 5
            || (is_holding_screen
                && held_long_enough
                && self.state.players[usize::from(roster)].contact_recovery_ticks > 0);
        let handler_v_max = if has_handler {
            let hr = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            if hr != ROSTER_IDX_NONE {
                crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                    &self.tunables,
                    &self.teams[off_idx].players[usize::from(hr) % 15],
                )
            } else {
                6.0
            }
        } else {
            6.0
        };
        let my_scr_half_w = self.teams[off_idx].players[usize::from(roster) % 15]
            .physical
            .screen_half_width_m();
        let handler_half_w = if has_handler {
            let hr = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            if hr != ROSTER_IDX_NONE {
                self.teams[off_idx].players[usize::from(hr) % 15]
                    .physical
                    .shoulder_half_width_m()
            } else {
                super::super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M
            }
        } else {
            super::super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M
        };
        let screen_contact_span =
            super::super::chain_physics::rigid_clearance_m(my_scr_half_w, handler_half_w);
        let handler_step_reach = handler_v_max * super::shared::STEP_REACH_HORIZON_S;
        let handler_vel_xy = if has_handler {
            belief.actors[handler_slot].vel_xy
        } else {
            [0.0, 0.0]
        };
        let handler_crossed_screen = !is_offball_screen
            && is_holding_screen
            && self.state.screen_ready_ticks[off_idx] >= 2
            && handler_is_driving
            && super::super::chain_physics::handler_cleared_screen_plane(
                handler_xy,
                handler_vel_xy,
                my_xy,
                rim_xy,
                screen_contact_span,
                handler_v_max,
            );
        let handler_used_or_left = handler_crossed_screen
            || (!is_offball_screen
                && held_long_enough
                && is_holding_screen
                && dist_to_handler > handler_step_reach * 1.25);
        let offball_screen_done = is_offball_screen && held_long_enough;
        let screen_value_lost = !has_handler
            || (!is_offball_screen
                && is_holding_screen
                && held_long_enough
                && (h_dist_rim < 4.0 || h_def_d > handler_step_reach * 1.15));
        // 物理等待窗口：由持球人从当前位置启动并越过掩护的运动学时间推导，不再硬编码固定秒数
        let hold_window_ticks = super::super::chain_physics::kinematic_eta_ticks(
            dist_to_handler + screen_contact_span * 2.0,
            handler_v_max * 0.65,
            10,
            16,
        );
        let pnr_branch_engaged = !is_offball_screen
            && is_holding_screen
            && self.state.screen_ready_ticks[off_idx] >= hold_window_ticks;
        // M66.1: 掩护人拆出后（was_screening 变为 false）必须在 2.2s 内持续保留 Roll/Pop 选项，
        // 否则 0.3s 后下一次决策帧会立刻丢弃顺下切回 relocate，导致“只挡不拆”。
        let continuing_pnr_roll_or_pop = !was_screening
            && harness.last_screen_end_tick > 0
            && self
                .state
                .sim_tick
                .saturating_sub(harness.last_screen_end_tick)
                <= 22
            && dist_rim > 2.05;
        // 只有真正站稳架设过掩护（is_holding_screen）后才触发顺下/外弹（screen_completed），
        // 绝不在掩护人尚在奔赴途中因队友传球（!has_handler）就误判掩护完成而半路改打顺下 Cut
        let screen_completed = (was_screening
            && is_holding_screen
            && (screen_contacted
                || handler_used_or_left
                || offball_screen_done
                || screen_value_lost
                || pnr_branch_engaged))
            || continuing_pnr_roll_or_pop;

        let pop_r =
            self.geom.three_arc_radius_m + 0.35 + f64::from((three_attr - 0.65).max(0.0)) * 0.65;
        let pop_angle = 0.62_f64;
        let pop_dx = pop_r * libm::cos(pop_angle);
        let pop_dy = (pop_r * libm::sin(pop_angle)).min(nav_bounds.max_y - 0.35);
        let dynamic_pop_target = |side_sign: f64| -> [f64; 2] {
            let (px, py) = nav_bounds.clamp(rim_xy.0 - attack_dir * pop_dx, side_sign * pop_dy);
            [px, py]
        };

        if screen_completed {
            let mut d1_on_ball = 99.0_f64;
            let mut d2_on_ball = 99.0_f64;
            let mut nearest_scr_def_d = 99.0_f64;
            let mut nearest_scr_def_rim = 99.0_f64;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                if has_handler {
                    let dh =
                        libm::hypot(ds.pos_xy[0] - handler_xy[0], ds.pos_xy[1] - handler_xy[1]);
                    if dh < d1_on_ball {
                        d2_on_ball = d1_on_ball;
                        d1_on_ball = dh;
                    } else if dh < d2_on_ball {
                        d2_on_ball = dh;
                    }
                }
                let d_me = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
                if d_me < nearest_scr_def_d {
                    nearest_scr_def_d = d_me;
                    nearest_scr_def_rim =
                        libm::hypot(rim_xy.0 - ds.pos_xy[0], rim_xy.1 - ds.pos_xy[1]);
                }
            }
            let blitz_blend = if !is_offball_screen && has_handler {
                ((3.0 - d2_on_ball) / 0.7).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let defense_dropping = !is_offball_screen
                && nearest_scr_def_d > 1.85
                && nearest_scr_def_rim + 0.85 < dist_rim;

            // 顺下（Deep Roll / Short Roll 连续插值）：直接按到达点终结 EPV 与二次进攻期望竞价，无角色加分
            if paint_crowd <= 1 || blitz_blend > 0.25 {
                let short_roll_depth =
                    (self.geom.paint_length_m - self.geom.rim_offset_m + 0.15).max(3.85);
                let short_x = rim_xy.0 - attack_dir * short_roll_depth;
                let short_y = (handler_xy[1] * 0.15).clamp(-1.2, 1.2);
                let deep_x = rim_xy.0 - attack_dir * 1.65;
                let deep_y = if my_xy[1] > 1.0e-6 {
                    1.35
                } else if my_xy[1] < -1.0e-6 {
                    -1.35
                } else {
                    1.35 * attack_dir
                };
                let (rx, ry) = nav_bounds.clamp(
                    deep_x * (1.0 - blitz_blend) + short_x * blitz_blend,
                    deep_y * (1.0 - blitz_blend) + short_y * blitz_blend,
                );
                let d_roll = libm::hypot(rx - my_xy[0], ry - my_xy[1]);
                let dt_roll = (d_roll / run_speed).clamp(0.28, 0.85);
                let sc_after_ds = sc_ds.saturating_sub((dt_roll * 10.0) as u16);
                let facing_roll = libm::atan2(rim_xy.1 - ry, rim_xy.0 - rx);
                let eval = eval_belief_shot_epv(
                    &self.geom,
                    &self.tunables,
                    &self.badges,
                    self.shot_kinematics.as_ref(),
                    belief,
                    def_lineup,
                    def_roster,
                    def_idx,
                    snap,
                    [rx, ry],
                    [0.0, 0.0],
                    facing_roll,
                    attack_dir,
                    true,
                    false,
                    dt_roll * 0.65,
                    my_fatigue,
                    my_rhythm,
                    0.12,
                    false,
                );
                let p_miss =
                    (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
                        .clamp(0.0, 1.0);
                let oreb_ev =
                    p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * OREB_EPV_DISCOUNT;
                // 夹击时短顺下制造 4 打 3 传导期望（以真实基础回合值的一小部分体现）
                let four_on_three_ev = (blitz_blend as f32) * 0.22;
                let roll_risk = if paint_crowd == 1 {
                    0.08 * (1.0 - blitz_blend as f32)
                } else {
                    0.04
                };
                out.push(Affordance {
                    kind: IntentKind::Cut,
                    target_slot: 0xFF,
                    target_xy: [rx, ry],
                    expected_value: eval.epv_pts + oreb_ev + four_on_three_ev,
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: roll_risk + (dt_roll as f32) * 0.05,
                    commit_ticks: 12,
                    // 顺下途中传球出手或球权在队友间转移不应打断拆下（接球本人会自动切入 on_ball）
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }

            // 外弹（Pick-and-Pop）：直接按外弹点 C&S EPV 与二次进攻期望竞价，射手自然外弹、终结型自然顺下
            let pref_sign = if my_xy[1] > 1.0e-6 {
                1.0
            } else if my_xy[1] < -1.0e-6 {
                -1.0
            } else {
                attack_dir
            };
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
            let d_pop = libm::hypot(pop_xy[0] - my_xy[0], pop_xy[1] - my_xy[1]);
            let dt_pop = (d_pop / run_speed).clamp(0.25, 0.85);
            let sc_after_ds = sc_ds.saturating_sub((dt_pop * 10.0) as u16);
            let facing_pop = libm::atan2(rim_xy.1 - pop_xy[1], rim_xy.0 - pop_xy[0]);
            let eval = eval_belief_shot_epv(
                &self.geom,
                &self.tunables,
                &self.badges,
                self.shot_kinematics.as_ref(),
                belief,
                def_lineup,
                def_roster,
                def_idx,
                snap,
                pop_xy,
                [0.0, 0.0],
                facing_pop,
                attack_dir,
                true,
                false,
                if defense_dropping {
                    dt_pop * 0.45
                } else {
                    dt_pop
                },
                my_fatigue,
                my_rhythm,
                0.12,
                false,
            );
            let p_miss =
                (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
                    .clamp(0.0, 1.0);
            let oreb_ev =
                p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * OREB_EPV_DISCOUNT;
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: 0xFF,
                target_xy: pop_xy,
                expected_value: eval.epv_pts + oreb_ev,
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: (dt_pop as f32) * 0.05,
                commit_ticks: 10,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        } else if !has_handler
            && was_screening
            && belief.ball.in_flight
            && usize::from(harness.intent.target_slot) < 10
            && belief.actors[usize::from(harness.intent.target_slot)].active
        {
            // 传球在空期间（!has_handler）保持正在奔赴/架设中的掩护意图连续性，避免 3~5 tick 飞行窗口强制将 SetScreen 打断成 Relocate
            out.push(Affordance {
                kind: IntentKind::SetScreen,
                target_slot: harness.intent.target_slot,
                target_xy: harness.intent.target_xy,
                expected_value: base_v + 0.20,
                spacing_value: 0.0,
                coach_alignment: 0.16,
                risk_cost: 0.04,
                commit_ticks: harness.intent.commit_ticks.max(6),
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        } else if has_handler && (!handler_is_driving || h_dist_rim >= self.geom.three_arc_radius_m - screen_contact_span || is_holding_screen || (was_screening && !is_offball_screen && dist_to_handler < handler_step_reach * 1.25)) {
            let handler_belief = &belief.actors[handler_slot];
            let handler_calling_screen = handler_belief.signal_cue == PublicCue::CallScreen as u8;
            let called_me_for_screen =
                handler_calling_screen && handler_belief.signal_target_slot == slot as u8;
            let observer_in_frontcourt = my_xy[0] * attack_dir > 0.0;

            let my_scr_q = screener_quality(snap);
            let is_good_screener = my_scr_q >= super::shared::MIN_SCREENER_QUALITY;
            let my_eta = dist_to_handler
                / crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                    &self.tunables,
                    snap,
                )
                .max(super::shared::MIN_KINEMATIC_SPEED_MPS);
            let step_bs_info = self.active_step_ball_screen(off_idx);
            let tactical_ctx_bs =
                self.tactical_context(off_idx, self.active_offensive_situation(off_idx));
            let designated_tactical_screener_slot = tactical_ctx_bs.zip(step_bs_info).and_then(
                |(tc, (h_role, scr_role, _, _, _, _))| {
                    if tc.role_bindings[handler_slot % 5] == h_role {
                        (0..5)
                            .find(|&p| tc.role_bindings[p] == scr_role)
                            .map(|p| off_idx * 5 + p)
                    } else {
                        None
                    }
                },
            );
            let is_tactical_bs_screener =
                observer_in_frontcourt && designated_tactical_screener_slot == Some(slot);
            // 运动学可达距离上限：由掩护人真实跑速与剩余进攻时间窗口推导，替代硬编码米数阈值
            let rem_attack_budget_s =
                (f64::from(sc_ds) * 0.1) - (super::shared::POST_SCREEN_ATTACK_WINDOW_S + super::shared::SCREEN_HOLD_FINISH_WINDOW_S);
            let scr_travel_budget_s = if is_tactical_bs_screener {
                rem_attack_budget_s.clamp(0.0, 2.6)
            } else if handler_calling_screen && observer_in_frontcourt {
                rem_attack_budget_s.clamp(0.0, 2.2)
            } else {
                rem_attack_budget_s.clamp(0.0, 1.5)
            };
            let max_screen_dist = run_speed * scr_travel_budget_s;
            let another_screener = (0..5).any(|p| {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                // 仅对同受益人的持球挡拆互斥，绝不让弱侧无球掩护（OffBallScreen）封杀强侧持球挡拆
                if (ts.action_cue == PlayerActionState::SetScreen as u8
                    && ts.signal_target_slot == handler_slot as u8)
                    || (ts.signal_cue
                        == crate::engine::l3_cognition::harness::PublicCue::BallScreen as u8
                        && ts.signal_target_slot == handler_slot as u8)
                {
                    return true;
                }
                let td_h = libm::hypot(ts.pos_xy[0] - handler_xy[0], ts.pos_xy[1] - handler_xy[1]);
                // 当本人是当前战术步指定的持球掩护人时，仅在持球人明确另叫他人时让位，不被非指定队友顺路抢占
                if is_tactical_bs_screener {
                    return handler_calling_screen
                        && handler_belief.signal_target_slot == s as u8
                        && td_h < max_screen_dist;
                }
                // 若存在当前战术步指定、已落位前场且物理可达的掩护队友，非指定队友主动让位，保持与 L4 角色绑定一致
                if !called_me_for_screen
                    && designated_tactical_screener_slot == Some(s)
                    && ts.pos_xy[0] * attack_dir > 0.0
                    && ts.signal_cue
                        != crate::engine::l3_cognition::harness::PublicCue::OffBallScreen as u8
                    && td_h < max_screen_dist
                {
                    return true;
                }
                let approach_v = if td_h > 1e-4 {
                    ((handler_xy[0] - ts.pos_xy[0]) * ts.vel_xy[0]
                        + (handler_xy[1] - ts.pos_xy[1]) * ts.vel_xy[1])
                        / td_h
                } else {
                    0.0
                };
                if td_h < handler_step_reach
                    && approach_v > crate::engine::l1_physics::screens::SCREEN_PLANTED_MAX_SPEED_M_S
                    && (td_h / approach_v) < my_eta
                    && td_h < dist_to_handler
                {
                    return true;
                }
                if called_me_for_screen {
                    return false;
                }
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
                if t_scr_q < super::shared::MIN_SCREENER_QUALITY {
                    return false;
                }
                let t_spd = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                    &self.tunables,
                    t_snap,
                );
                let t_eta = td_h / t_spd.max(super::shared::MIN_KINEMATIC_SPEED_MPS);
                t_eta + super::shared::SCREEN_ETA_HYSTERESIS_S < my_eta
                    || (libm::fabs(t_eta - my_eta) <= super::shared::SCREEN_ETA_HYSTERESIS_S
                        && (t_scr_q > my_scr_q + 0.04
                            || (libm::fabs(f64::from(t_scr_q - my_scr_q)) <= 0.04 && s < slot)))
            });
            let already_bs_this_handler = harness.intent.kind == IntentKind::SetScreen
                && harness.intent.target_slot == handler_slot as u8;
            let max_h_def_d = if is_tactical_bs_screener {
                handler_step_reach * super::shared::TACTICAL_SCREEN_DEF_REACH_MULT
            } else if already_bs_this_handler {
                handler_step_reach * 1.20
            } else if handler_calling_screen && observer_in_frontcourt {
                handler_step_reach * super::shared::CALL_SCREEN_DEF_REACH_MULT
            } else {
                handler_step_reach * 0.72
            };
            let eligible_screener = is_good_screener
                || is_tactical_bs_screener
                || (called_me_for_screen && observer_in_frontcourt);
            let h_r = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            let h_three_attr = if h_r != ROSTER_IDX_NONE {
                f32::from(
                    self.teams[off_idx].players[usize::from(h_r) % 15].attributes
                        [AttrIdx::ThreePoint],
                ) / 99.0
            } else {
                0.50
            };
            let break_dx_from_rim = self.geom.corner_break_dx() - self.geom.rim_offset_m;
            let h_above_break = (rim_xy.0 - handler_xy[0]) * attack_dir >= break_dx_from_rim;
            let handler_screen_worthy =
                h_three_attr >= 0.48 || (handler_calling_screen && observer_in_frontcourt);
            let screen_cd = if called_me_for_screen { 10 } else { 35 };
            let own_screen_ready = harness.last_screen_end_tick == 0
                || self.state.sim_tick >= harness.last_screen_end_tick.saturating_add(screen_cd);
            let min_screen_dist = if already_bs_this_handler || is_holding_screen {
                0.0
            } else {
                screen_contact_span
            };
            // 纯运动学可行性：剩余进攻时间必须覆盖掩护人跑动到达时间与借掩护发起窗口；
            // 空间下界直接取球场几何油漆区前沿（NBA/FIBA 自适应），上界为半场中线
            let min_bs_rim_dist = self.geom.paint_length_m - self.geom.rim_offset_m;
            let max_bs_rim_dist = self.geom.half_length_m - self.geom.rim_offset_m;
            let screen_time_feasible = f64::from(sc_ds) * 0.1
                >= if is_holding_screen {
                    super::shared::SCREEN_HOLD_FINISH_WINDOW_S
                } else {
                    my_eta + super::shared::POST_SCREEN_ATTACK_WINDOW_S
                };
            if screen_time_feasible
                && observer_in_frontcourt
                && (min_bs_rim_dist..=max_bs_rim_dist).contains(&h_dist_rim)
                && h_above_break
                && h_def_d < max_h_def_d
                && handler_screen_worthy
                && own_screen_ready
                && dist_to_handler > min_screen_dist
                && dist_to_handler < max_screen_dist
                && !another_screener
                && eligible_screener
            {
                // 物理掩护锚点锁定：立定后脚底钉死当前站位；奔赴途中只要旧锚点仍处于持球人一步覆盖半径内
                // 且对追防线段构成真实刚体绕行或处于双倍刚体接触包络内，即保持锁定不抖动
                let locked_anchor = if is_holding_screen && already_bs_this_handler {
                    let (cx, cy) = nav_bounds.clamp(my_xy[0], my_xy[1]);
                    Some((cx, cy))
                } else if harness.intent.kind == IntentKind::SetScreen
                    && harness.intent.target_slot == handler_slot as u8
                {
                    let prev_xy = harness.intent.target_xy;
                    let prev_to_h =
                        libm::hypot(prev_xy[0] - handler_xy[0], prev_xy[1] - handler_xy[1]);
                    let prev_to_def =
                        libm::hypot(prev_xy[0] - h_def_xy[0], prev_xy[1] - h_def_xy[1]);
                    let still_obstructs = screen_detour_m(
                        h_def_xy,
                        handler_xy,
                        prev_xy,
                        screen_contact_span,
                    ) > 0.0
                        || prev_to_def <= screen_contact_span * 2.0;
                    let in_bounds = prev_xy[0].is_finite()
                        && prev_xy[1].is_finite()
                        && prev_xy[0] >= nav_bounds.min_x
                        && prev_xy[0] <= nav_bounds.max_x
                        && prev_xy[1] >= nav_bounds.min_y
                        && prev_xy[1] <= nav_bounds.max_y;
                    if in_bounds
                        && prev_to_h >= screen_contact_span
                        && prev_to_h <= handler_step_reach
                        && still_obstructs
                    {
                        Some((prev_xy[0], prev_xy[1]))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let (screen_x, screen_y) = if let Some(anchor) = locked_anchor {
                    anchor
                } else {
                    let step_bs = self.active_step_ball_screen(off_idx);
                    let default_rub = crate::tactics::choose_screen_rub_sign(
                        (handler_xy[0], handler_xy[1]),
                        (my_xy[0], my_xy[1]),
                        self.geom.half_width_m,
                    );
                    let center_deadzone = snap.physical.shoulder_half_width_m();
                    let rub_sign = match step_bs.map(|(_, _, side, _, _, _)| side) {
                        Some(crate::tactical_ir::ScreenDirection::TowardMiddle)
                            if handler_xy[1].abs() > center_deadzone =>
                        {
                            -handler_xy[1].signum()
                        }
                        Some(crate::tactical_ir::ScreenDirection::TowardBaseline)
                            if handler_xy[1].abs() > center_deadzone =>
                        {
                            handler_xy[1].signum()
                        }
                        _ => default_rub,
                    };
                    let scr_geom = crate::tactics::compute_ball_screen_geometry(
                        (handler_xy[0], handler_xy[1]),
                        (my_xy[0], my_xy[1]),
                        self.state.players[usize::from(roster)].facing_rad,
                        (h_def_xy[0], h_def_xy[1]),
                        rim_xy,
                        rub_sign,
                    );
                    // 掩护角度偏置围绕追防人中心旋转（而非持球人中心），确保掩护墙始终紧贴防守人髋侧而非偏到持球人身后变成空气掩护
                    let (raw_sx, raw_sy) = if let Some((_, _, _, _, _, angle_bias)) = step_bs {
                        let a = f64::from(angle_bias.clamp(-0.35, 0.35));
                        if a.abs() > 0.01 {
                            let dx = scr_geom.anchor_xy.0 - h_def_xy[0];
                            let dy = scr_geom.anchor_xy.1 - h_def_xy[1];
                            let (sa, ca) = libm::sincos(a);
                            (h_def_xy[0] + dx * ca - dy * sa, h_def_xy[1] + dx * sa + dy * ca)
                        } else {
                            scr_geom.anchor_xy
                        }
                    } else {
                        scr_geom.anchor_xy
                    };
                    let (mut sx, mut sy) = nav_bounds.clamp(raw_sx, raw_sy);
                    let s_to_h = libm::hypot(sx - handler_xy[0], sy - handler_xy[1]);
                    // 保持与持球人双倍刚体安全启动间距（2 * screen_contact_span），随球员真实体型自适应
                    let min_anchor_sep = 2.0 * screen_contact_span;
                    if s_to_h < min_anchor_sep && s_to_h > 1e-4 {
                        let scale = min_anchor_sep / s_to_h;
                        (sx, sy) = nav_bounds.clamp(
                            handler_xy[0] + (sx - handler_xy[0]) * scale,
                            handler_xy[1] + (sy - handler_xy[1]) * scale,
                        );
                    }
                    (sx, sy)
                };
                let pressure_factor =
                    ((max_h_def_d - h_def_d) / max_h_def_d.max(0.5)).clamp(0.0, 1.0) as f32;
                let committed_close_approach = observer_in_frontcourt
                    && harness.intent.kind == IntentKind::SetScreen
                    && harness.intent.target_slot == handler_slot as u8
                    && my_eta <= super::shared::COMMITTED_SCREEN_APPROACH_ETA_S;
                let call_ev = if observer_in_frontcourt && called_me_for_screen {
                    0.34_f32
                } else if committed_close_approach {
                    0.32_f32
                } else if observer_in_frontcourt && handler_calling_screen {
                    0.18_f32
                } else {
                    0.0_f32
                };
                // 掩护净期望得分 = 剩余时间基准值 + 掩护创造的边际优势（质量 × 压迫 × 无优势破局）
                let screen_gain = (my_scr_q * 0.24 * (0.35 + 0.65 * pressure_factor)
                    + no_adv_against_wall * 0.22)
                    .min(0.40)
                    + call_ev;
                let scr_path_clr = teammate_path_clearance_excluding_m(
                    belief,
                    off_idx,
                    slot,
                    Some(handler_slot),
                    my_xy,
                    [screen_x, screen_y],
                );
                let scr_clear_band = 2.0 * screen_contact_span;
                let scr_traffic_risk = if scr_path_clr < scr_clear_band {
                    ((scr_clear_band - scr_path_clr) / screen_contact_span.max(0.5)).clamp(0.0, 1.0)
                        as f32
                        * 0.18
                } else {
                    0.0_f32
                };
                let travel_risk = (dist_to_handler as f32 * 0.015)
                    + (clock_urgency - 0.45).max(0.0) * 0.35
                    + scr_traffic_risk;
                let step_bs_align = if let (Some(tc), Some((h_role, scr_role, _, _, _, _))) = (
                    self.tactical_context(off_idx, self.active_offensive_situation(off_idx)),
                    self.active_step_ball_screen(off_idx),
                ) {
                    let my_t_role = tc.role_bindings[slot % 5];
                    let h_t_role = tc.role_bindings[handler_slot % 5];
                    if my_t_role == scr_role && h_t_role == h_role {
                        0.36_f32
                    } else if my_t_role == scr_role {
                        0.20_f32
                    } else {
                        0.0_f32
                    }
                } else {
                    0.0_f32
                };
                // 物理到达承诺期：按真实跑动到达时间 + 站稳停留窗口推导，杜绝跑到一半承诺到期提前放弃掩护
                let scr_travel_d = libm::hypot(screen_x - my_xy[0], screen_y - my_xy[1]);
                let scr_eta_ticks = ((scr_travel_d / run_speed.max(super::shared::MIN_KINEMATIC_SPEED_MPS)) * 10.0).ceil().clamp(0.0, 20.0) as u8;
                let scr_commit = scr_eta_ticks.saturating_add(7).clamp(10, 24);
                out.push(Affordance {
                    kind: IntentKind::SetScreen,
                    target_slot: handler_slot as u8,
                    target_xy: [screen_x, screen_y],
                    expected_value: base_v + screen_gain,
                    spacing_value: 0.0,
                    coach_alignment: step_bs_align,
                    risk_cost: 0.04 + if already_bs_this_handler { travel_risk * 0.45 } else { travel_risk },
                    commit_ticks: scr_commit,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED,
                });
            }

            // 无球掩护（Pin-Down / Flare / Split）：严格单掩护协调（若已有队友在执行或奔赴持球/无球掩护，则保持拉空间而非扎堆设掩护）
            let already_obs = harness.intent.kind == IntentKind::SetScreen
                && harness.intent.target_slot != handler_slot as u8
                && harness.intent.target_slot < 10;
            let active_obs_spec = self.active_step_offball_screen(off_idx);
            let tactical_obs_ben_role = tactical_ctx_bs
                .zip(active_obs_spec)
                .and_then(|(tc, (scr_role, ben_role, _))| {
                    (tc.role_bindings[slot % 5] == scr_role).then_some(ben_role)
                });
            let is_tactical_obs_screener = tactical_obs_ben_role.is_some();
            // 同类无球掩护严格互斥；非战术编排的自发无球掩护也不与已激活的持球挡拆争抢空间
            let mut any_active_obs = false;
            let mut higher_prio_obs = false;
            let my_d_rim_obs = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
            for p in 0..5 {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    continue;
                }
                let ts = &belief.actors[s];
                let valid_obs_tgt =
                    ts.signal_target_slot < 10 && ts.signal_target_slot != handler_slot as u8;
                let is_obs = ts.signal_cue
                    == crate::engine::l3_cognition::harness::PublicCue::OffBallScreen as u8
                    || (ts.action_cue == PlayerActionState::SetScreen as u8 && valid_obs_tgt);
                if is_obs {
                    any_active_obs = true;
                    let ts_d_rim = libm::hypot(rim_xy.0 - ts.pos_xy[0], rim_xy.1 - ts.pos_xy[1]);
                    let tie_eps = snap.physical.shoulder_half_width_m();
                    if ts_d_rim + tie_eps < my_d_rim_obs
                        || ((ts_d_rim - my_d_rim_obs).abs() <= tie_eps && p < (slot % 5))
                    {
                        higher_prio_obs = true;
                    }
                }
            }
            let any_active_bs = (0..5).any(|p| {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                ts.signal_cue
                    == crate::engine::l3_cognition::harness::PublicCue::BallScreen as u8
                    || (ts.action_cue == PlayerActionState::SetScreen as u8
                        && ts.signal_target_slot == handler_slot as u8)
            });
            let screen_slot_conflict =
                higher_prio_obs || (!already_obs && any_active_obs) || (!is_tactical_obs_screener && any_active_bs);
            if own_screen_ready
                && screen_time_feasible
                && (!handler_is_driving || already_obs || is_tactical_obs_screener)
                && observer_in_frontcourt
                && (eligible_screener || is_tactical_obs_screener)
                && !screen_slot_conflict
                && h_dist_rim < if already_obs || is_tactical_obs_screener { max_bs_rim_dist } else { (self.geom.three_arc_radius_m + handler_step_reach).min(max_bs_rim_dist) }
            {
                let mut best_offball_target: Option<(u8, [f64; 2], f32, f64, f64)> = None;
                for p in 0..5 {
                    let s = off_idx * 5 + p;
                    if s == slot || s == handler_slot || !belief.actors[s].active {
                        continue;
                    }
                    let t_r = self.state.team_states[off_idx].active_lineup_slots[p];
                    if t_r == ROSTER_IDX_NONE {
                        continue;
                    }
                    let t_three = f32::from(
                        self.teams[off_idx].players[usize::from(t_r) % 15].attributes
                            [AttrIdx::ThreePoint],
                    ) / 99.0;
                    let is_tactical_obs_ben = tactical_ctx_bs
                        .zip(tactical_obs_ben_role)
                        .is_some_and(|(tc, ben_role)| tc.role_bindings[p] == ben_role);
                    if !is_tactical_obs_ben && t_three < 0.68 {
                        continue;
                    }
                    let t_xy = belief.actors[s].pos_xy;
                    if t_xy[0] * attack_dir <= 0.0 {
                        continue;
                    }
                    let t_snap_ben = &self.teams[off_idx].players[usize::from(t_r) % 15];
                    let obs_contact_span = super::super::chain_physics::rigid_clearance_m(
                        my_scr_half_w,
                        t_snap_ben.physical.shoulder_half_width_m(),
                    );
                    let d_me_t = libm::hypot(t_xy[0] - my_xy[0], t_xy[1] - my_xy[1]);
                    let same_obs_target = already_obs && harness.intent.target_slot == s as u8;
                    let obs_min_d = if same_obs_target { 0.0 } else { obs_contact_span };
                    let obs_rem_s = (f64::from(sc_ds) * 0.1) - super::shared::POST_SCREEN_ATTACK_WINDOW_S;
                    let obs_budget_s = if is_tactical_obs_ben {
                        obs_rem_s.clamp(0.0, 1.6)
                    } else if same_obs_target {
                        obs_rem_s.clamp(0.0, 1.3)
                    } else {
                        obs_rem_s.clamp(0.0, 1.1)
                    };
                    let obs_max_d = run_speed * obs_budget_s;
                    if !(obs_min_d..=obs_max_d).contains(&d_me_t) {
                        continue;
                    }
                    // 确定性同行运动学去重：按真实到达时间 ETA 比较，避免同拍双人启动无球掩护
                    if !same_obs_target && !is_tactical_obs_ben {
                        let my_obs_eta = d_me_t / run_speed.max(super::shared::MIN_KINEMATIC_SPEED_MPS);
                        let other_closer_obs = (0..5).any(|op| {
                            let os = off_idx * 5 + op;
                            if os == slot || os == handler_slot || os == s || !belief.actors[os].active {
                                return false;
                            }
                            let or = self.state.team_states[off_idx].active_lineup_slots[op];
                            if or == ROSTER_IDX_NONE {
                                return false;
                            }
                            let o_snap = &self.teams[off_idx].players[usize::from(or) % 15];
                            if screener_quality(o_snap) < super::shared::MIN_SCREENER_QUALITY {
                                return false;
                            }
                            let d_o_t = libm::hypot(
                                belief.actors[os].pos_xy[0] - t_xy[0],
                                belief.actors[os].pos_xy[1] - t_xy[1],
                            );
                            let o_spd = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                                &self.tunables,
                                o_snap,
                            );
                            let o_eta = d_o_t / o_spd.max(super::shared::MIN_KINEMATIC_SPEED_MPS);
                            o_eta + super::shared::SCREEN_ETA_HYSTERESIS_S < my_obs_eta
                                || ((o_eta - my_obs_eta).abs() <= super::shared::SCREEN_ETA_HYSTERESIS_S
                                    && os < slot)
                        });
                        if other_closer_obs {
                            continue;
                        }
                    }
                    let mut td_d = 99.0_f64;
                    let mut td_xy = t_xy;
                    let mut td_def_half_w = super::super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M;
                    for dp in 0..5 {
                        let ds_slot = def_idx * 5 + dp;
                        if !belief.actors[ds_slot].active {
                            continue;
                        }
                        let dd = libm::hypot(
                            belief.actors[ds_slot].pos_xy[0] - t_xy[0],
                            belief.actors[ds_slot].pos_xy[1] - t_xy[1],
                        );
                        if dd < td_d {
                            td_d = dd;
                            td_xy = belief.actors[ds_slot].pos_xy;
                            let dr = self.state.team_states[def_idx].active_lineup_slots[dp];
                            if dr != ROSTER_IDX_NONE {
                                td_def_half_w = self.teams[def_idx].players[usize::from(dr) % 15]
                                    .physical
                                    .shoulder_half_width_m();
                            }
                        }
                    }
                    let t_step_reach =
                        crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                            &self.tunables,
                            t_snap_ben,
                        ) * super::shared::STEP_REACH_HORIZON_S;
                    let obs_td_max = if is_tactical_obs_ben {
                        t_step_reach * 1.15
                    } else if same_obs_target {
                        t_step_reach * 0.90
                    } else {
                        t_step_reach * 0.72
                    };
                    if td_d < obs_td_max {
                        let tightness =
                            ((obs_td_max - td_d) / obs_td_max.max(0.5)).clamp(0.0, 1.0) as f32;
                        let tactical_bonus = if is_tactical_obs_ben { 0.35_f32 } else { 0.0_f32 };
                        let gain = tightness * (t_three - 0.55).max(0.05) * 0.42
                            + my_scr_q * 0.14
                            + tactical_bonus
                            - (d_me_t as f32 * 0.025);
                        if best_offball_target.is_none_or(|b| gain > b.2) {
                            let dx_dt = td_xy[0] - t_xy[0];
                            let dy_dt = td_xy[1] - t_xy[1];
                            let d_dt = libm::hypot(dx_dt, dy_dt).max(1e-4);
                            let ux_dt = dx_dt / d_dt;
                            let uy_dt = dy_dt / d_dt;
                            let t_center_deadzone = t_snap_ben.physical.shoulder_half_width_m();
                            let curl_y_sgn = if t_xy[1] > t_center_deadzone {
                                -1.0
                            } else if t_xy[1] < -t_center_deadzone {
                                1.0
                            } else {
                                -attack_dir
                            };
                            let active_obs = self.active_step_offball_screen(off_idx);
                            // 物理贴髋设掩护：由掩护人肩宽与追防人肩宽合成真实接触包络，确保卡在追防人髋侧
                            let scr_hw = snap.physical.screen_half_width_m();
                            let hip_span = scr_hw + td_def_half_w;
                            let hip_major = hip_span * super::shared::OBS_HIP_MAJOR_RATIO;
                            let hip_minor = hip_span * super::shared::OBS_HIP_MINOR_RATIO;
                            let hip_depth = hip_span * super::shared::OBS_HIP_DEPTH_RATIO;
                            let hip_diag = hip_span * super::shared::OBS_HIP_DIAG_RATIO;
                            let (mut raw_ax, mut raw_ay) = match active_obs.map(|(_, _, st)| st) {
                                Some(crate::tactical_ir::OffBallScreenStyle::PinDown) => (
                                    td_xy[0] + ux_dt * hip_depth - attack_dir * hip_major,
                                    td_xy[1] + uy_dt * hip_depth + curl_y_sgn * hip_minor,
                                ),
                                Some(crate::tactical_ir::OffBallScreenStyle::Flare) => (
                                    td_xy[0] + ux_dt * hip_depth - attack_dir * hip_minor,
                                    td_xy[1] + uy_dt * hip_depth + curl_y_sgn * hip_major,
                                ),
                                Some(crate::tactical_ir::OffBallScreenStyle::BackScreen) => (
                                    td_xy[0] + ux_dt * hip_depth + attack_dir * hip_major,
                                    td_xy[1] + uy_dt * hip_depth + curl_y_sgn * hip_minor,
                                ),
                                Some(crate::tactical_ir::OffBallScreenStyle::CrossScreen) => (
                                    td_xy[0] + ux_dt * hip_depth,
                                    td_xy[1] + uy_dt * hip_depth + curl_y_sgn * hip_major,
                                ),
                                None => (
                                    td_xy[0] + ux_dt * hip_depth - attack_dir * hip_diag,
                                    td_xy[1] + uy_dt * hip_depth + curl_y_sgn * hip_diag,
                                ),
                            };
                            let dx_st = raw_ax - t_xy[0];
                            let dy_st = raw_ay - t_xy[1];
                            // 物理擦肩通道：按受益人与掩护人真实肩宽保留最小擦肩间距
                            let min_obs_rub = super::super::chain_physics::shoulder_rub_offset_m(
                                t_snap_ben.physical.shoulder_half_width_m(),
                                scr_hw,
                            );
                            let d_st = libm::hypot(dx_st, dy_st);
                            if d_st < min_obs_rub {
                                let (pux, puy) = if d_st > 1e-4 {
                                    (dx_st / d_st, dy_st / d_st)
                                } else {
                                    let fb_len = libm::hypot(-attack_dir, curl_y_sgn);
                                    (-attack_dir / fb_len, curl_y_sgn / fb_len)
                                };
                                raw_ax = t_xy[0] + pux * min_obs_rub;
                                raw_ay = t_xy[1] + puy * min_obs_rub;
                            }
                            let (ax, ay) = nav_bounds.clamp(raw_ax, raw_ay);
                            best_offball_target = Some((s as u8, [ax, ay], gain, t_step_reach, obs_contact_span));
                        }
                    }
                }
                if let Some((sh_slot, raw_scr_xy, obs_gain, sh_step_reach, sh_contact_span)) =
                    best_offball_target
                {
                    let scr_xy = if harness.intent.kind == IntentKind::SetScreen
                        && harness.intent.target_slot == sh_slot
                    {
                        let prev_xy = harness.intent.target_xy;
                        let sh_xy = belief.actors[usize::from(sh_slot)].pos_xy;
                        let prev_to_sh = libm::hypot(prev_xy[0] - sh_xy[0], prev_xy[1] - sh_xy[1]);
                        let in_bounds = prev_xy[0].is_finite()
                            && prev_xy[1].is_finite()
                            && prev_xy[0] >= nav_bounds.min_x
                            && prev_xy[0] <= nav_bounds.max_x
                            && prev_xy[1] >= nav_bounds.min_y
                            && prev_xy[1] <= nav_bounds.max_y;
                        if in_bounds && prev_to_sh >= sh_contact_span && prev_to_sh <= sh_step_reach {
                            prev_xy
                        } else {
                            raw_scr_xy
                        }
                    } else {
                        raw_scr_xy
                    };
                    let mut split_align = if self.active_action_has_post_seal(off_idx) {
                        0.12_f32
                    } else {
                        0.0_f32
                    };
                    if let (Some(tc), Some((scr_role, ben_role, _))) = (
                        self.tactical_context(off_idx, self.active_offensive_situation(off_idx)),
                        self.active_step_offball_screen(off_idx),
                    ) {
                        if tc.role_bindings[slot % 5] == scr_role {
                            split_align = split_align.max(
                                if tc.role_bindings[usize::from(sh_slot) % 5] == ben_role {
                                    0.38_f32
                                } else {
                                    0.14_f32
                                },
                            );
                        }
                    }
                    let obs_path_clr = teammate_path_clearance_excluding_m(
                        belief,
                        off_idx,
                        slot,
                        Some(usize::from(sh_slot)),
                        my_xy,
                        scr_xy,
                    );
                    let obs_clear_band = 2.0 * sh_contact_span;
                    let obs_traffic_risk = if obs_path_clr < obs_clear_band {
                        ((obs_clear_band - obs_path_clr) / sh_contact_span.max(0.5))
                            .clamp(0.0, 1.0) as f32
                            * 0.18
                    } else {
                        0.0_f32
                    };
                    let obs_travel_d = libm::hypot(scr_xy[0] - my_xy[0], scr_xy[1] - my_xy[1]);
                    let obs_travel_eta_s =
                        obs_travel_d / run_speed.max(super::shared::MIN_KINEMATIC_SPEED_MPS);
                    let obs_eta_ticks = (obs_travel_eta_s * 10.0).ceil().clamp(0.0, 18.0) as u8;
                    let obs_commit = obs_eta_ticks.saturating_add(7).clamp(10, 22);
                    // 同货币校准：无球掩护的边际收益按接球概率同量纲折算，并计入跑动时间成本，避免无战术要求时全队到处乱做无球掩护
                    out.push(Affordance {
                        kind: IntentKind::SetScreen,
                        target_slot: sh_slot,
                        target_xy: scr_xy,
                        expected_value: base_v
                            + (obs_gain * 0.62).clamp(0.0, 0.24)
                            + if already_obs
                                && obs_travel_eta_s <= super::shared::COMMITTED_SCREEN_APPROACH_ETA_S
                            {
                                0.22
                            } else {
                                0.0
                            },
                        spacing_value: 0.0,
                        coach_alignment: split_align,
                        risk_cost: 0.04
                            + (obs_travel_d as f32) * if already_obs { 0.008 } else { 0.018 }
                            + (clock_urgency - 0.50).max(0.0) * 0.32
                            + obs_traffic_risk,
                        commit_ticks: obs_commit,
                        // 遵循 M8 架构不变量：订阅 PASS_IN_FLIGHT（以便球传向自己时立即响应接球），非传向自己时由 SetScreen 连续竞价保持
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                }
            }
        }

        // 3. 非掩护态的内线外弹接球机会（仅在无编译空间拓扑时启用；有空间拓扑时 4! 槽位已自动将射手拉至三分线外，避免与 HoldSpace/Relocate 抖动）
        let already_pop = harness.intent.kind == IntentKind::PopOut;
        if self.active_spacing_topology(off_idx).is_none()
            && !screen_completed
            && (dist_rim < 5.5 || already_pop)
            && three_attr >= 0.70
        {
            let pref_sign = if my_xy[1] > 1.0e-6 {
                1.0
            } else if my_xy[1] < -1.0e-6 {
                -1.0
            } else {
                attack_dir
            };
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
                let d_pop = libm::hypot(pop_xy[0] - my_xy[0], pop_xy[1] - my_xy[1]);
                let dt_pop = (d_pop / run_speed).clamp(0.28, 0.85);
                let sc_after_ds = sc_ds.saturating_sub((dt_pop * 10.0) as u16);
                let facing_pop = libm::atan2(rim_xy.1 - pop_xy[1], rim_xy.0 - pop_xy[0]);
                let eval = eval_belief_shot_epv(
                    &self.geom,
                    &self.tunables,
                    &self.badges,
                    self.shot_kinematics.as_ref(),
                    belief,
                    def_lineup,
                    def_roster,
                    def_idx,
                    snap,
                    pop_xy,
                    [0.0, 0.0],
                    facing_pop,
                    attack_dir,
                    true,
                    false,
                    dt_pop,
                    my_fatigue,
                    my_rhythm,
                    0.12,
                    false,
                );
                let p_miss =
                    (1.0 - eval.p_clean_make - eval.p_and1 - eval.p_foul_miss - eval.p_blk_tov)
                        .clamp(0.0, 1.0);
                let oreb_ev =
                    p_miss * BASE_OREB_RATE * clock_reset_value(sc_after_ds) * OREB_EPV_DISCOUNT;
                let pop_ev = base_v + 0.28 * (eval.epv_pts + oreb_ev - base_v);
                out.push(Affordance {
                    kind: IntentKind::PopOut,
                    target_slot: 0xFF,
                    target_xy: pop_xy,
                    expected_value: pop_ev,
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: (dt_pop as f32) * 0.05,
                    commit_ticks: 6,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
        }
        screen_completed
    }

    /// 通用编译战术原语无球执行（PostSeal / Dho / OffBallScreen 受益人借掩护切出 / GhostSlip）。
    /// 严格遵守纯 WorldBelief 约束、零逐战术硬编码与 180° 主客对称，以真实 coach_alignment 参与统一 EPV 竞价。
    #[allow(clippy::too_many_arguments)]
    fn push_tactical_primitive_affordances(
        &self,
        slot: usize,
        off_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        handler_slot: usize,
        has_handler: bool,
        handler_xy: [f64; 2],
        three_attr: f32,
        sc_ds: u16,
        base_v: f32,
        screen_completed: bool,
        out: &mut AffordanceSet,
    ) {
        if screen_completed || sc_ds < 28 || my_xy[0] * attack_dir <= 0.0 {
            return;
        }
        let Some(tc) = self.tactical_context(off_idx, self.active_offensive_situation(off_idx))
        else {
            return;
        };
        let Some(step) = self.active_action_step(off_idx) else {
            return;
        };
        let belief = &self.player_harnesses[slot].belief;
        let my_role = tc.role_bindings[slot % 5];

        let find_role_slot = |role_id: u16| -> Option<usize> {
            for p in 0..5 {
                let s = off_idx * 5 + p;
                if s != slot
                    && tc.role_bindings[p] == role_id
                    && belief.actors[s].active
                    && belief.actors[s].pos_xy[0] * attack_dir > 0.0
                {
                    return Some(s);
                }
            }
            None
        };

        let strong_sign = if has_handler && handler_xy[1] > 0.15 {
            1.0
        } else if has_handler && handler_xy[1] < -0.15 {
            -1.0
        } else {
            attack_dir
        };

        for prim in step.primitives.iter().flatten() {
            match *prim {
                crate::tactical_ir::CompiledCoopPrimitive::PostSeal { actor_role, .. } => {
                    if my_role == actor_role {
                        // 强侧高位肘区/腰位要位卡位（距筐 ~4.5m <= 5.4m，兼顾进攻三秒安全与高位策应视野）
                        let seal_x = rim_xy.0 - attack_dir * 4.15;
                        let seal_y = strong_sign * (self.geom.paint_width_m * 0.5 + 0.55);
                        let (sx, sy) = nav_bounds.clamp(seal_x, seal_y);
                        let d_seal = libm::hypot(sx - my_xy[0], sy - my_xy[1]);
                        if d_seal > 1.05 {
                            out.push(Affordance {
                                kind: IntentKind::Cut,
                                target_slot: 0xFF,
                                target_xy: [sx, sy],
                                expected_value: base_v + 0.14,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.04,
                                commit_ticks: 12,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        } else {
                            out.push(Affordance {
                                kind: IntentKind::HoldSpace,
                                target_slot: 0xFF,
                                target_xy: my_xy,
                                expected_value: base_v + 0.14,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.02,
                                commit_ticks: 10,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED,
                            });
                        }
                    }
                }
                crate::tactical_ir::CompiledCoopPrimitive::Dho {
                    handler_role,
                    receiver_role,
                    ..
                } => {
                    if my_role == handler_role {
                        // 手递手中轴无球时上提至强侧高位肘区接球发起手递手
                        let hub_x = rim_xy.0 - attack_dir * 4.85;
                        let hub_y = strong_sign * (self.geom.paint_width_m * 0.5 + 0.75);
                        let (hx, hy) = nav_bounds.clamp(hub_x, hub_y);
                        let d_hub = libm::hypot(hx - my_xy[0], hy - my_xy[1]);
                        if d_hub > 1.05 {
                            out.push(Affordance {
                                kind: IntentKind::Cut,
                                target_slot: 0xFF,
                                target_xy: [hx, hy],
                                expected_value: base_v + 0.15,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.04,
                                commit_ticks: 12,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        } else {
                            out.push(Affordance {
                                kind: IntentKind::HoldSpace,
                                target_slot: 0xFF,
                                target_xy: my_xy,
                                expected_value: base_v + 0.15,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.02,
                                commit_ticks: 10,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED,
                            });
                        }
                    } else if my_role == receiver_role {
                        if let Some(h_slot) = find_role_slot(handler_role) {
                            let h_xy = belief.actors[h_slot].pos_xy;
                            let h_has_or_receiving = belief.ball.owner_slot == h_slot as u8
                                || (belief.ball.in_flight
                                    && libm::hypot(
                                        belief.ball.pos_xy[0] - h_xy[0],
                                        belief.ball.pos_xy[1] - h_xy[1],
                                    ) <= 4.5);
                            if !h_has_or_receiving {
                                continue;
                            }
                            let to_rim_x = rim_xy.0 - h_xy[0];
                            let to_rim_y = rim_xy.1 - h_xy[1];
                            let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.25);
                            let ux = to_rim_x / to_rim_len;
                            let uy = to_rim_y / to_rim_len;
                            let curl_side = if h_xy[1] > 0.15 {
                                -1.0
                            } else if h_xy[1] < -0.15 {
                                1.0
                            } else {
                                -attack_dir
                            };
                            let my_r = self.state.team_states[off_idx].active_lineup_slots[slot % 5];
                            let my_hw = if my_r != ROSTER_IDX_NONE {
                                self.teams[off_idx].players[usize::from(my_r) % 15]
                                    .physical
                                    .shoulder_half_width_m()
                            } else {
                                crate::engine::l3_cognition::chain_physics::DEFAULT_BODY_HALF_WIDTH_M
                            };
                            let h_r = self.state.team_states[off_idx].active_lineup_slots[h_slot % 5];
                            let h_hw = if h_r != ROSTER_IDX_NONE {
                                self.teams[off_idx].players[usize::from(h_r) % 15]
                                    .physical
                                    .shoulder_half_width_m()
                            } else {
                                crate::engine::l3_cognition::chain_physics::DEFAULT_BODY_HALF_WIDTH_M
                            };
                            let rub = crate::engine::l3_cognition::chain_physics::shoulder_rub_offset_m(
                                my_hw,
                                h_hw,
                            );
                            let (cx, cy) = nav_bounds.clamp(
                                h_xy[0] - ux * (0.5 * rub) + (-uy) * curl_side * rub,
                                h_xy[1] - uy * (0.5 * rub) + ux * curl_side * rub,
                            );
                            out.push(Affordance {
                                kind: IntentKind::Cut,
                                target_slot: h_slot as u8,
                                target_xy: [cx, cy],
                                expected_value: base_v + 0.15,
                                spacing_value: 0.0,
                                coach_alignment: 0.38,
                                risk_cost: 0.04,
                                commit_ticks: 10,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        }
                    }
                }
                crate::tactical_ir::CompiledCoopPrimitive::OffBallScreen {
                    screener_role,
                    beneficiary_role,
                    style,
                } => {
                    if my_role == beneficiary_role {
                        if let Some(scr_slot) = find_role_slot(screener_role) {
                            let scr_b = &belief.actors[scr_slot];
                            let d_scr = libm::hypot(
                                scr_b.pos_xy[0] - my_xy[0],
                                scr_b.pos_xy[1] - my_xy[1],
                            );
                            let scr_active = scr_b.action_cue == PlayerActionState::SetScreen as u8
                                || (scr_b.signal_cue
                                    == crate::engine::l3_cognition::harness::PublicCue::OffBallScreen
                                        as u8
                                    && d_scr <= 2.4);
                            if scr_active && d_scr <= 5.2 {
                                let arc_r = self.geom.three_arc_radius_m + 0.45;
                                let side_y = if my_xy[1] > 0.15 {
                                    1.0
                                } else if my_xy[1] < -0.15 {
                                    -1.0
                                } else {
                                    attack_dir
                                };
                                match style {
                                    crate::tactical_ir::OffBallScreenStyle::Flare => {
                                        let flare_y = -strong_sign
                                            * (arc_r * 0.78).min(nav_bounds.max_y - 0.5);
                                        let flare_x = rim_xy.0 - attack_dir * (arc_r * 0.65);
                                        let (fx, fy) = nav_bounds.clamp(flare_x, flare_y);
                                        out.push(Affordance {
                                            kind: IntentKind::PopOut,
                                            target_slot: scr_slot as u8,
                                            target_xy: [fx, fy],
                                            expected_value: base_v + 0.16,
                                            spacing_value: 0.0,
                                            coach_alignment: 0.36,
                                            risk_cost: 0.04,
                                            commit_ticks: 10,
                                            abort_mask: abort_flags::POSSESSION_CHANGED
                                                | abort_flags::BALL_OWNER_CHANGED
                                                | abort_flags::PASS_IN_FLIGHT
                                                | abort_flags::SHOT_RELEASED
                                                | abort_flags::ARRIVED_TARGET,
                                        });
                                    }
                                    crate::tactical_ir::OffBallScreenStyle::PinDown => {
                                        let (cx, cy) = nav_bounds.clamp(
                                            rim_xy.0 - attack_dir * (arc_r * 0.76),
                                            side_y * (arc_r * 0.66).min(nav_bounds.max_y - 0.5),
                                        );
                                        out.push(Affordance {
                                            kind: IntentKind::Cut,
                                            target_slot: scr_slot as u8,
                                            target_xy: [cx, cy],
                                            expected_value: base_v + 0.16,
                                            spacing_value: 0.0,
                                            coach_alignment: 0.36,
                                            risk_cost: 0.04,
                                            commit_ticks: 10,
                                            abort_mask: abort_flags::POSSESSION_CHANGED
                                                | abort_flags::BALL_OWNER_CHANGED
                                                | abort_flags::PASS_IN_FLIGHT
                                                | abort_flags::SHOT_RELEASED
                                                | abort_flags::ARRIVED_TARGET,
                                        });
                                    }
                                    crate::tactical_ir::OffBallScreenStyle::BackScreen
                                    | crate::tactical_ir::OffBallScreenStyle::CrossScreen => {
                                        let (cx, cy) = nav_bounds.clamp(
                                            rim_xy.0 - attack_dir * 1.65,
                                            (scr_b.pos_xy[1] * 0.25).clamp(-1.6, 1.6),
                                        );
                                        out.push(Affordance {
                                            kind: IntentKind::Cut,
                                            target_slot: scr_slot as u8,
                                            target_xy: [cx, cy],
                                            expected_value: base_v + 0.16,
                                            spacing_value: 0.0,
                                            coach_alignment: 0.36,
                                            risk_cost: 0.04,
                                            commit_ticks: 10,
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
                    }
                }
                crate::tactical_ir::CompiledCoopPrimitive::GhostSlip {
                    actor_role,
                    pop_bias,
                    ..
                } => {
                    if my_role == actor_role && has_handler {
                        let d_h = libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]);
                        if d_h > 2.65 {
                            let (gx, gy) = nav_bounds.clamp(
                                handler_xy[0] + attack_dir * 0.85,
                                handler_xy[1] + strong_sign * 1.15,
                            );
                            out.push(Affordance {
                                kind: IntentKind::Cut,
                                target_slot: handler_slot as u8,
                                target_xy: [gx, gy],
                                expected_value: base_v + 0.14,
                                spacing_value: 0.0,
                                coach_alignment: 0.34,
                                risk_cost: 0.04,
                                commit_ticks: 8,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        } else if pop_bias >= 0.45 && three_attr >= 0.65 {
                            let arc_r = self.geom.three_arc_radius_m + 0.50;
                            let (px, py) = nav_bounds.clamp(
                                rim_xy.0 - attack_dir * (arc_r * 0.82),
                                strong_sign * (arc_r * 0.58).min(nav_bounds.max_y - 0.5),
                            );
                            out.push(Affordance {
                                kind: IntentKind::PopOut,
                                target_slot: 0xFF,
                                target_xy: [px, py],
                                expected_value: base_v + 0.16,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.04,
                                commit_ticks: 10,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        } else {
                            let (rx, ry) = nav_bounds.clamp(
                                rim_xy.0 - attack_dir * 1.65,
                                -strong_sign * 1.25,
                            );
                            out.push(Affordance {
                                kind: IntentKind::Cut,
                                target_slot: 0xFF,
                                target_xy: [rx, ry],
                                expected_value: base_v + 0.16,
                                spacing_value: 0.0,
                                coach_alignment: 0.36,
                                risk_cost: 0.04,
                                commit_ticks: 10,
                                abort_mask: abort_flags::POSSESSION_CHANGED
                                    | abort_flags::BALL_OWNER_CHANGED
                                    | abort_flags::PASS_IN_FLIGHT
                                    | abort_flags::SHOT_RELEASED
                                    | abort_flags::ARRIVED_TARGET,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_off_ball_spacing_and_hold(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        _dist_rim: f64,
        handler_slot: usize,
        has_handler: bool,
        handler_xy: [f64; 2],
        handler_is_driving: bool,
        _nearest_mate_d: f64,
        _nearest_mate_xy: [f64; 2],
        three_attr: f32,
        sc_ds: u16,
        base_v: f32,
        my_fatigue: f64,
        screen_completed: bool,
        out: &mut AffordanceSet,
    ) {
        let belief = &self.player_harnesses[slot].belief;
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let def_roster = &self.teams[def_idx].players;
        let def_lineup = &self.state.team_states[def_idx].active_lineup_slots;
        let handler_in_corner = has_handler && is_in_corner_trap(&self.geom, handler_xy);
        let run_speed = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            snap,
        ) * 0.78;
        let my_rhythm = self.state.players[usize::from(roster)].rhythm_score
            + self.state.team_states[off_idx].team_momentum * 0.25;

        let h_to_rim_x = rim_xy.0 - handler_xy[0];
        let h_to_rim_y = rim_xy.1 - handler_xy[1];
        let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
        let h_ux = h_to_rim_x / h_to_rim_len;
        let h_uy = h_to_rim_y / h_to_rim_len;

        // 单一货币物理空间势场（零 PlayConcept / OffensiveRole 魔法表）：
        // 直接评估每个候补站位的真实 C&S 预期得分减去拥挤、传球阴影与突破走廊阻塞折损
        let eval_spot_epv = |cand_xy: [f64; 2], check_path_and_claim: bool| -> (f32, f64) {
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
                let d_eff = d_now.min(libm::hypot(fut_x - cand_xy[0], fut_y - cand_xy[1]));
                if d_eff < min_m {
                    min_m = d_eff;
                }
                if check_path_and_claim {
                    // 连续光滑的队友占位折扣（消除 4.8m 处的 0.75 阶跃悬崖导致的跨场目标跳变）
                    let advantage_m = my_d_to_spot - d_eff;
                    let prox_scale = ((11.5 - d_eff) / 6.5).clamp(0.55, 1.0);
                    if advantage_m > 0.15 {
                        let pen = (((advantage_m - 0.15) / 2.2).clamp(0.0, 1.0) * 1.45 * prox_scale)
                            as f32;
                        claimed_pen = claimed_pen.max(pen);
                    } else if advantage_m > -0.35 && t_slot < slot {
                        let pen = (0.75 * prox_scale) as f32;
                        claimed_pen = claimed_pen.max(pen);
                    }
                    if my_d_to_spot > 1.0 {
                        for pt in [ts.pos_xy, [fut_x, fut_y]] {
                            let vx = pt[0] - my_xy[0];
                            let vy = pt[1] - my_xy[1];
                            let proj = vx * move_ux + vy * move_uy;
                            if proj > 0.35 && proj < my_d_to_spot - 0.25 {
                                let perp = libm::fabs(vx * move_uy - vy * move_ux);
                                if perp < 2.25 {
                                    path_cross_pen =
                                        path_cross_pen.max(((2.25 - perp) as f32 * 0.65).min(1.15));
                                }
                            }
                        }
                    }
                }
            }

            let my_is_screening = self.player_harnesses[slot].intent.kind == IntentKind::SetScreen
                || is_off_ball_actor_screening(belief, slot);
            let (repulsion_pot, _) = eval_non_screening_repulsion_potential(
                cand_xy,
                slot,
                off_idx,
                belief,
                my_is_screening,
            );
            let crowd_pen = (if min_m < 3.8 {
                let x = ((3.8 - min_m) / 1.8) as f32;
                let close = ((2.65 - min_m).max(0.0) / 1.0) as f32;
                (x * x * 1.25 + close * close * 1.80).min(3.50)
            } else {
                0.0
            } + repulsion_pot)
                .min(4.80);
            // 强侧清空（Clear-out）：持球人 1v1 优势对位且无活跃挡拆指令时，突破扇形走廊平滑排斥无球队友至弱侧 45°/底角
            let handler_clearout_strength = if has_handler
                && !my_is_screening
                && belief.actors[handler_slot].signal_cue != PublicCue::BallScreen as u8
                && (0..5).all(|t_pos| {
                    let ts = off_idx * 5 + t_pos;
                    !belief.actors[ts].active || !is_off_ball_actor_screening(belief, ts)
                })
            {
                let hr = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
                if hr != ROSTER_IDX_NONE {
                    let h_snap = &self.teams[off_idx].players[usize::from(hr) % 15];
                    let mut best_d_slot = 0xFFusize;
                    let mut best_d = 99.0_f64;
                    for d_pos in 0..5 {
                        let ds = def_idx * 5 + d_pos;
                        if belief.actors[ds].active {
                            let d = libm::hypot(
                                belief.actors[ds].pos_xy[0] - handler_xy[0],
                                belief.actors[ds].pos_xy[1] - handler_xy[1],
                            );
                            if d < best_d {
                                best_d = d;
                                best_d_slot = d_pos;
                            }
                        }
                    }
                    if best_d_slot < 5 {
                        let dr = self.state.team_states[def_idx].active_lineup_slots[best_d_slot];
                        if dr != ROSTER_IDX_NONE {
                            let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
                            let iso_adv = super::shared::eval_iso_matchup_advantage(h_snap, d_snap);
                            let late_w = ((70.0 - f32::from(sc_ds)) / 50.0).clamp(0.0, 1.0);
                            ((iso_adv - 0.18).max(0.0) * 1.45
                                + late_w * (iso_adv + 0.10).max(0.0) * 0.85)
                                .clamp(0.0, 1.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    }
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let c_dist_rim_pre = libm::hypot(rim_xy.0 - cand_xy[0], rim_xy.1 - cand_xy[1]);
            let clearout_fan_pen = if c_dist_rim_pre < 2.8 {
                0.0
            } else {
                eval_iso_clearout_fan_repulsion(
                    cand_xy,
                    handler_xy,
                    rim_xy,
                    handler_clearout_strength,
                )
            };
            let drive_corridor_pen = (if in_drive_corridor(
                handler_is_driving,
                handler_xy,
                h_ux,
                h_uy,
                h_to_rim_len,
                cand_xy,
                snap.physical.shoulder_half_width_m(),
                self.geom.paint_width_m * 0.5,
            ) {
                0.95_f32
            } else {
                0.0
            }) + clearout_fan_pen;

            let c_in_backcourt = cand_xy[0] * attack_dir <= 0.5;
            let c_dist_rim = libm::hypot(rim_xy.0 - cand_xy[0], rim_xy.1 - cand_xy[1]);
            let d_handler = libm::hypot(handler_xy[0] - cand_xy[0], handler_xy[1] - cand_xy[1]);

            // 全队单一货币 EPV = p_touch * 个人接球出手期望增益 + (1 - p_touch) * 拉开防守人的牵制力外部性
            // （零角色表、零战术名义分：三分射手把防守人拉出协防半径显著抬高持球人突破 EPV；非射手在三分线牵制力趋近 0）
            let shot_threat = if c_in_backcourt {
                -0.65
                    - ((c_dist_rim - (self.geom.three_arc_radius_m + 1.45)).max(0.0) as f32 * 0.025)
                        .min(0.35)
            } else {
                let facing = libm::atan2(rim_xy.1 - cand_xy[1], rim_xy.0 - cand_xy[0]);
                let dt_spot = (my_d_to_spot / run_speed).clamp(0.0, 0.55);
                let eval = eval_belief_shot_epv(
                    &self.geom,
                    &self.tunables,
                    &self.badges,
                    self.shot_kinematics.as_ref(),
                    belief,
                    def_lineup,
                    def_roster,
                    def_idx,
                    snap,
                    cand_xy,
                    [0.0, 0.0],
                    facing,
                    attack_dir,
                    true,
                    false,
                    (dt_spot + 0.34).min(0.85),
                    my_fatigue,
                    my_rhythm,
                    0.12,
                    false,
                );
                let own_shot_delta = eval.epv_pts - BASE_POSS_EPV;
                let help_ref = (self.geom.paint_length_m - self.geom.rim_offset_m + 0.65).max(4.4);
                let pull_out = ((c_dist_rim - help_ref) / 2.8).clamp(-0.75, 1.0) as f32;
                let is_three_spot = self
                    .geom
                    .is_three_pointer(cand_xy[0], cand_xy[1], attack_dir);
                let mid_attr = f32::from(snap.attributes[AttrIdx::MidRange]) / 99.0;
                let gravity_strength = if is_three_spot {
                    ((three_attr - 0.50) / 0.36).clamp(0.0, 1.0)
                } else {
                    (mid_attr - 0.65).clamp(0.0, 0.35)
                };
                let drive_mult = if handler_is_driving {
                    1.35_f32
                } else {
                    1.0_f32
                };
                // 球队级物理空间外部性：
                // 1) 同侧堆叠折损：若同半边（|y|>1.2m）已有 >=2 名队友，单个协防人即可一防二，牵制力急剧衰减；
                // 2) 底角深度拉伸：合法底角三分点拉长弱侧 LowMan 扑防距离至 ~5.5m，显著抬高持球人突破/顺下期望。
                let mut same_half_mates = 0u8;
                if libm::fabs(cand_xy[1]) > 1.2 {
                    for t_pos in 0..5 {
                        let t_slot = off_idx * 5 + t_pos;
                        if t_slot == slot || !belief.actors[t_slot].active {
                            continue;
                        }
                        let txy = belief.actors[t_slot].pos_xy;
                        if txy[0] * attack_dir > 0.0
                            && libm::fabs(txy[1]) > 1.2
                            && txy[1] * cand_xy[1] > 0.0
                        {
                            same_half_mates += 1;
                        }
                    }
                }
                let lateral_balance_scale = if same_half_mates >= 3 {
                    0.35_f32
                } else if same_half_mates == 2 {
                    0.68_f32
                } else {
                    1.0_f32
                };
                let dist_baseline = (self.geom.half_length_m - cand_xy[0] * attack_dir).max(0.0);
                let corner_stretch =
                    if is_three_spot && dist_baseline <= 4.3 && libm::fabs(cand_xy[1]) >= 6.4 {
                        0.18_f32 * gravity_strength
                    } else {
                        0.0_f32
                    };
                // 物理射程衰减：超过三分线外 1.8m（接近中线 Logo）无真实投篮威胁与牵制力，杜绝中线发呆骗取高 EPV
                let range_decay = if c_dist_rim > self.geom.three_arc_radius_m + 1.8 {
                    (1.0 - (c_dist_rim - (self.geom.three_arc_radius_m + 1.8)) / 2.2)
                        .clamp(0.0, 1.0) as f32
                } else {
                    1.0_f32
                };
                let gravity_ext_epv = if pull_out >= 0.0 {
                    (pull_out * gravity_strength * 0.62 * range_decay + corner_stretch)
                        * drive_mult
                        * lateral_balance_scale
                } else {
                    // 站进协防半径内会把自己的防守人带入禁区，损毁持球人突破终结期望
                    pull_out * 0.58 * drive_mult
                };
                let p_touch = 0.28_f32;
                p_touch * own_shot_delta + (1.0 - p_touch) * gravity_ext_epv
            };

            // 传球走廊可达性（阴影遮挡 & 底角受困接应）
            let pass_window = if d_handler > 3.6 && d_handler < 11.8 {
                0.08_f32
            } else if d_handler < 2.6 {
                -0.36_f32
            } else {
                -0.12_f32
            };
            let corner_relief = if handler_in_corner && !c_in_backcourt {
                let same_corner = (cand_xy[0] * handler_xy[0] > 0.0)
                    && (cand_xy[1] * handler_xy[1] > 0.0)
                    && is_in_corner_trap(&self.geom, cand_xy);
                let release_valve = (3.8..=8.5).contains(&d_handler)
                    && libm::fabs(cand_xy[1]) < self.geom.half_width_m - 2.3
                    && cand_xy[0] * attack_dir > 1.0;
                if same_corner {
                    -1.00_f32
                } else if release_valve {
                    0.26_f32
                } else {
                    0.0_f32
                }
            } else {
                0.0_f32
            };

            let pass_lane_pen = if has_handler && !c_in_backcourt && d_handler > 2.2 {
                let pl_ux = (cand_xy[0] - handler_xy[0]) / d_handler;
                let pl_uy = (cand_xy[1] - handler_xy[1]) / d_handler;
                let mut min_lane_def_spot = 99.0_f64;
                for d_pos in 0..5 {
                    let d_slot = def_idx * 5 + d_pos;
                    let ds = &belief.actors[d_slot];
                    if !ds.active {
                        continue;
                    }
                    let vx = ds.pos_xy[0] - handler_xy[0];
                    let vy = ds.pos_xy[1] - handler_xy[1];
                    let proj = vx * pl_ux + vy * pl_uy;
                    if proj > 0.6 && proj < d_handler - 0.4 {
                        let perp = libm::fabs(vx * pl_uy - vy * pl_ux);
                        if perp < min_lane_def_spot {
                            min_lane_def_spot = perp;
                        }
                    }
                }
                // 连续光滑传球视野梯度（随持球人/防守轴线移动自然牵引无球人 Drift / Lift，消除阶跃死区）
                (((min_lane_def_spot - 1.15) / 0.85).clamp(-1.0, 1.0) as f32) * 0.16
            } else {
                0.0_f32
            };

            // 刚体掩护绕行几何收益：任意静止/设障队友截断最近防守人到 cand_xy 的扑防线段时，
            // 防守人被迫绕行掩护墙，使 Curl（绕掩护切筐）与 Flare（绕掩护外弹）从刚体几何自然涌现
            let screen_rub_epv = if !c_in_backcourt {
                let mut nearest_def_xy: Option<[f64; 2]> = None;
                let mut nearest_def_d = 99.0_f64;
                for d_pos in 0..5 {
                    let ds = &belief.actors[def_idx * 5 + d_pos];
                    if !ds.active {
                        continue;
                    }
                    let dd = libm::hypot(ds.pos_xy[0] - cand_xy[0], ds.pos_xy[1] - cand_xy[1]);
                    if dd < nearest_def_d {
                        nearest_def_d = dd;
                        nearest_def_xy = Some(ds.pos_xy);
                    }
                }
                if let Some(dxy) = nearest_def_xy {
                    if nearest_def_d < 4.5 {
                        let mut max_detour = 0.0_f64;
                        for t_pos in 0..5 {
                            let t_slot = off_idx * 5 + t_pos;
                            if t_slot == slot
                                || t_slot == handler_slot
                                || !belief.actors[t_slot].active
                            {
                                continue;
                            }
                            let ts = &belief.actors[t_slot];
                            let t_spd = libm::hypot(ts.vel_xy[0], ts.vel_xy[1]);
                            let is_wall =
                                ts.action_cue == PlayerActionState::SetScreen as u8 || t_spd < 0.85;
                            if is_wall {
                                let dt = screen_detour_m(dxy, cand_xy, ts.pos_xy, 0.95);
                                if dt > max_detour {
                                    max_detour = dt;
                                }
                            }
                        }
                        ((max_detour / 1.4).clamp(0.0, 1.0) as f32) * 0.28
                    } else {
                        0.0_f32
                    }
                } else {
                    0.0_f32
                }
            } else {
                0.0_f32
            };

            (
                shot_threat + pass_window + corner_relief + pass_lane_pen + screen_rub_epv
                    - crowd_pen
                    - claimed_pen
                    - path_cross_pen
                    - drive_corridor_pen,
                min_m,
            )
        };

        // 优先使用编译空间拓扑的去中心化 4! 互斥槽位分配（Shared Floor Topology + Decentralized Optimal Assignment）：
        // 每名非战术核心无球人获得清晰、互斥的球场落位点（StrongCorner/WeakCorner/WeakWing/Top/WeakDunker），
        // 未到位时直线干脆跑位（Relocate + ARRIVED_TARGET），到位后立刻静立持位拉开空间（HoldSpace），彻底消除 0.45s 局部梯度漫游。
        if let Some(spacing) = self.active_spacing_topology(off_idx) {
            let mut team_three_attrs = [0.5_f32; 5];
            for p in 0..5 {
                let r = self.state.team_states[off_idx].active_lineup_slots[p];
                if r != ROSTER_IDX_NONE {
                    team_three_attrs[p] = f32::from(
                        self.teams[off_idx].players[usize::from(r) % 15].attributes
                            [AttrIdx::ThreePoint],
                    ) / 99.0;
                }
            }
            let assignment =
                crate::engine::l3_cognition::floor_spacing::assign_floor_slot_for_off_ball(
                    belief,
                    &self.geom,
                    spacing,
                    &self.coach_intents[off_idx].slot_roles,
                    &team_three_attrs,
                    slot,
                    off_idx,
                    def_idx,
                    attack_dir,
                    rim_xy,
                    nav_bounds,
                    handler_slot,
                    has_handler,
                    handler_xy,
                    handler_is_driving,
                );
            let assigned_xy = assignment.tactical_xy;
            let dist_to_slot = libm::hypot(assigned_xy[0] - my_xy[0], assigned_xy[1] - my_xy[1]);
            let (cur_epv, cur_min_mate) = eval_spot_epv(my_xy, false);
            let (slot_epv, _) = eval_spot_epv(assigned_xy, false);
            let my_in_backcourt = my_xy[0] * attack_dir <= 0.5;
            let my_oob = self.geom.is_out_of_bounds(my_xy[0], my_xy[1]);
            let cur_in_drive_lane = in_drive_corridor(
                handler_is_driving,
                handler_xy,
                h_ux,
                h_uy,
                h_to_rim_len,
                my_xy,
                snap.physical.shoulder_half_width_m(),
                self.geom.paint_width_m * 0.5,
            );
            let need_separate = cur_min_mate < OFF_BALL_SEPARATE_NEED_M;
            let sc_hold_feasible = sc_ds >= 20;
            let hold_base = if sc_hold_feasible { base_v } else { base_v * 0.85 };
            let screen_defer = if screen_completed { 0.45_f32 } else { 0.0_f32 };

            let active_screen_intent = self.player_harnesses[slot].intent.kind == IntentKind::SetScreen
                || self.state.players[usize::from(roster)].action_state == PlayerActionState::SetScreen;
            let screen_beneficiary = self.player_harnesses[slot].intent.target_slot;
            let rescue_min_mate = if active_screen_intent && !screen_completed {
                let mut min_other = 99.0_f64;
                for t_pos in 0..5 {
                    let t_slot = off_idx * 5 + t_pos;
                    if t_slot == slot
                        || t_slot == usize::from(screen_beneficiary)
                        || !belief.actors[t_slot].active
                    {
                        continue;
                    }
                    let d = libm::hypot(
                        my_xy[0] - belief.actors[t_slot].pos_xy[0],
                        my_xy[1] - belief.actors[t_slot].pos_xy[1],
                    );
                    if d < min_other {
                        min_other = d;
                    }
                }
                min_other
            } else {
                cur_min_mate
            };
            // 若当前步骤给本球员分配了近距战术协作原语（掩护/手递手/幽灵掩护），不将正常靠拢误判为拥挤逃离
            let has_close_tactical_role = self
                .tactical_context(off_idx, self.active_offensive_situation(off_idx))
                .zip(self.active_action_step(off_idx))
                .is_some_and(|(tc, step)| {
                    let my_r = tc.role_bindings[slot % 5];
                    step.primitives.iter().flatten().any(|pr| match *pr {
                        crate::tactical_ir::CompiledCoopPrimitive::BallScreen { screener_role, .. } => {
                            my_r == screener_role
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::OffBallScreen {
                            screener_role,
                            beneficiary_role,
                            ..
                        } => my_r == screener_role || my_r == beneficiary_role,
                        crate::tactical_ir::CompiledCoopPrimitive::Dho {
                            handler_role,
                            receiver_role,
                            ..
                        } => my_r == handler_role || my_r == receiver_role,
                        crate::tactical_ir::CompiledCoopPrimitive::PostSeal { actor_role, .. } => {
                            my_r == actor_role
                        }
                        crate::tactical_ir::CompiledCoopPrimitive::GhostSlip { actor_role, .. } => {
                            my_r == actor_role
                        }
                        _ => false,
                    })
                });
            let active_screening =
                self.player_harnesses[slot].intent.kind == IntentKind::SetScreen;
            let spacing_rescue = if !has_close_tactical_role && !active_screening && rescue_min_mate < 2.35 {
                let sev = ((2.35 - rescue_min_mate) / 1.15).clamp(0.0, 1.0) as f32;
                (sev * 0.36).min(0.42)
            } else {
                0.0
            };

            // 施密特滞回死区：进入 HoldSpace 需要 <= 1.05m，保持 HoldSpace 允许至 1.95m，消除槽位边缘抖动
            let slot_tol = if self.player_harnesses[slot].intent.kind == IntentKind::HoldSpace {
                1.65
            } else {
                1.05
            };
            let my_is_screening_a = active_screen_intent || is_off_ball_actor_screening(belief, slot);
            let (cur_rep_pot, cur_non_screen_min_d) = eval_non_screening_repulsion_potential(
                my_xy,
                slot,
                off_idx,
                belief,
                my_is_screening_a,
            );
            let rep_shift = compute_non_screening_repulsion_shift(
                my_xy,
                slot,
                off_idx,
                belief,
                my_is_screening_a,
                attack_dir,
            );
            let clearout_shift = if has_handler
                && !my_is_screening_a
                && !has_close_tactical_role
                && belief.actors[handler_slot].signal_cue != PublicCue::BallScreen as u8
            {
                let hr = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
                let mut best_d_slot = 0xFFusize;
                let mut best_d = 99.0_f64;
                for d_pos in 0..5 {
                    let ds = def_idx * 5 + d_pos;
                    if belief.actors[ds].active {
                        let d = libm::hypot(
                            belief.actors[ds].pos_xy[0] - handler_xy[0],
                            belief.actors[ds].pos_xy[1] - handler_xy[1],
                        );
                        if d < best_d {
                            best_d = d;
                            best_d_slot = d_pos;
                        }
                    }
                }
                let cs = if hr != ROSTER_IDX_NONE && best_d_slot < 5 {
                    let dr = self.state.team_states[def_idx].active_lineup_slots[best_d_slot];
                    if dr != ROSTER_IDX_NONE {
                        let iso_adv = super::shared::eval_iso_matchup_advantage(
                            &self.teams[off_idx].players[usize::from(hr) % 15],
                            &self.teams[def_idx].players[usize::from(dr) % 15],
                        );
                        let late_w = ((70.0 - f32::from(sc_ds)) / 50.0).clamp(0.0, 1.0);
                        ((iso_adv - 0.18).max(0.0) * 1.45
                            + late_w * (iso_adv + 0.10).max(0.0) * 0.85)
                            .clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                compute_iso_clearout_shift(my_xy, handler_xy, rim_xy, cs, attack_dir)
            } else {
                [0.0, 0.0]
            };
            let clearout_active = libm::hypot(clearout_shift[0], clearout_shift[1]) > 0.25;
            let reloc_target_xy = if cur_rep_pot > 0.0 || clearout_active {
                let w = if cur_rep_pot > 0.0 {
                    ((OFF_BALL_CROWD_REPULSION_RADIUS_M - cur_non_screen_min_d) / 0.55)
                        .clamp(0.55, 1.0)
                } else {
                    0.65
                };
                let (rx, ry) = nav_bounds.clamp(
                    my_xy[0] + rep_shift[0] + clearout_shift[0],
                    my_xy[1] + rep_shift[1] + clearout_shift[1],
                );
                let (bx, by) = nav_bounds.clamp(
                    assigned_xy[0] * (1.0 - w) + rx * w,
                    assigned_xy[1] * (1.0 - w) + ry * w,
                );
                [bx, by]
            } else {
                assigned_xy
            };
            let arrived_at_slot = !my_in_backcourt
                && !my_oob
                && !need_separate
                && cur_rep_pot <= 0.0
                && !clearout_active
                && !cur_in_drive_lane
                && dist_to_slot <= slot_tol;
            if !arrived_at_slot {
                let reloc_dist = libm::hypot(reloc_target_xy[0] - my_xy[0], reloc_target_xy[1] - my_xy[1]);
                let reloc_commit = ((reloc_dist / run_speed.max(1.0)) * 10.0)
                    .ceil()
                    .clamp(4.0, 14.0) as u8;
                let reloc_progress_bonus = if my_in_backcourt || my_oob {
                    0.35_f32
                } else {
                    0.02_f32
                };
                out.push(Affordance {
                    kind: IntentKind::Relocate,
                    target_slot: 0xFF,
                    target_xy: reloc_target_xy,
                    expected_value: (hold_base
                        + (slot_epv * 0.12).clamp(-0.20, 0.05)
                        + reloc_progress_bonus
                        + spacing_rescue
                        + (cur_rep_pot * 0.28).min(0.55)
                        + if clearout_active { 0.24 } else { 0.0 })
                        .max(0.05),
                    spacing_value: 0.0,
                    coach_alignment: 0.0,
                    risk_cost: 0.02 + screen_defer,
                    commit_ticks: reloc_commit,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
            // 未落入专属战术空间槽位（如滞留中线 Logo 或空旷无威胁区）时，原地静立存在真实空间失位代价
            let off_slot_hold_pen = if dist_to_slot > slot_tol {
                ((dist_to_slot - slot_tol) as f32 * 0.10).min(0.42)
            } else {
                0.0_f32
            };
            let hold_risk = if my_oob {
                0.65_f32
            } else if my_in_backcourt {
                0.45_f32
            } else if cur_rep_pot > 0.0 || clearout_active {
                (0.45_f32 + cur_rep_pot * 0.35).min(1.35)
            } else if need_separate || cur_in_drive_lane {
                0.35_f32
            } else {
                0.02_f32 + off_slot_hold_pen
            };
            out.push(Affordance {
                kind: IntentKind::HoldSpace,
                target_slot: 0xFF,
                target_xy: my_xy,
                expected_value: (hold_base + (cur_epv * 0.12).clamp(-0.20, 0.05)).max(0.05),
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: hold_risk + screen_defer,
                commit_ticks: 12,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::HANDLER_DRIVING
                    | abort_flags::SPACE_COMPROMISED,
            });
            return;
        }

        // 统一滚动时域物理可达集控制（无编译拓扑时的通用回退，0-alloc、严格 180° 主客对称）：
        // 动作空间 = 身体坐标系 0.45s 物理可达速度盘 R(x, v, tau)；
        // 目标泛函 = J(x', v') = 0.35 * V_now(x') + 0.65 * max_g [V(g) - lambda_go * t_kin(x', v' -> g)] - effort_pen。
        // 所有 Relocate / HoldSpace / 转换推进 / Drift / Lift / Curl / Flare 均由同一连续优化器涌现，
        // 物理上彻底杜绝远距地标跨半场瞬移与前/后场硬编码分叉。
        let my_vel = belief.actors[slot].vel_xy;
        let my_max_spd = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            snap,
        )
        .max(4.5);
        let my_max_acc = crate::world_physics::ground_accel_mps2(
            snap.attributes[AttrIdx::Acceleration],
            snap.physical.weight_kg,
        );

        let (_, cur_min_mate) = eval_spot_epv(my_xy, false);
        let my_in_backcourt = my_xy[0] * attack_dir <= 0.5;
        let cur_in_drive_lane = in_drive_corridor(
            handler_is_driving,
            handler_xy,
            h_ux,
            h_uy,
            h_to_rim_len,
            my_xy,
            snap.physical.shoulder_half_width_m(),
            self.geom.paint_width_m * 0.5,
        );
        let need_separate = cur_min_mate < OFF_BALL_SEPARATE_NEED_M;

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
        let corner_y = (self.geom.corner_three_dist_m + 0.20)
            .min(self.geom.half_width_m - 0.55)
            .min(nav_bounds.max_y);
        let corner_dx = (self.geom.corner_break_dx() - self.geom.rim_offset_m).clamp(1.25, 2.2);
        let dunk_dx = (self.geom.restricted_area_radius_m + 0.35).max(1.55);
        let dunk_y = (self.geom.paint_width_m * 0.5 + 0.25).min(nav_bounds.max_y - 0.5);
        let elbow_dx = (self.geom.paint_length_m - self.geom.rim_offset_m + 0.35).max(3.8);

        // 1. 预评估编译空间拓扑的终端价值锚点（配置驱动，仅用于 Bellman Value-to-Go，不直接瞬移）。
        let fallback_regions: [[f64; 2]; 14] = [
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, attack_dir * corner_y),
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, -attack_dir * corner_y),
            sample_arc(arc_r, attack_dir * 1.18),
            sample_arc(arc_r, -attack_dir * 1.18),
            sample_arc(arc_r, attack_dir * 0.78),
            sample_arc(arc_r, -attack_dir * 0.78),
            sample_arc(arc_r, attack_dir * 0.40),
            sample_arc(arc_r, -attack_dir * 0.40),
            sample_arc(arc_r, 0.0),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, attack_dir * dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, -attack_dir * dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, attack_dir * dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, -attack_dir * dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * 1.45, 0.0),
        ];
        let (terminal_regions, terminal_count) = match self.active_spacing_topology(off_idx) {
            Some(spacing) => {
                let slots = crate::engine::l3_cognition::floor_spacing::compute_floor_topology(
                    &self.geom,
                    spacing,
                    attack_dir,
                    rim_xy,
                    nav_bounds,
                    handler_xy,
                    handler_is_driving,
                );
                let mut regions = [[0.0_f64; 2]; 14];
                for (i, slot) in slots.iter().enumerate() {
                    regions[i] = slot.xy;
                }
                (regions, slots.len())
            }
            None => (fallback_regions, 14usize),
        };
        let my_off_role = self.coach_intents[off_idx].slot_roles[slot % 5];
        let mut terminal_vals = [0.0_f32; 14];
        for i in 0..terminal_count {
            let rxy = terminal_regions[i];
            let r_dist_rim = libm::hypot(rim_xy.0 - rxy[0], rim_xy.1 - rxy[1]);
            let r_depth = (rim_xy.0 - rxy[0]) * attack_dir;
            let r_abs_y = libm::fabs(rxy[1]);
            let is_corner = r_depth < 3.0 && r_abs_y > 5.0;
            let is_dunker_or_paint = r_dist_rim < 3.2;
            let is_elbow_or_high = (3.2..=5.8).contains(&r_dist_rim) && r_abs_y < 3.5;
            let is_perimeter_arc = r_dist_rim >= self.geom.three_arc_radius_m - 0.35;
            let role_prior = match my_off_role {
                crate::OffensiveRole::RollBig => {
                    if is_dunker_or_paint {
                        0.16_f32
                    } else if is_elbow_or_high {
                        0.06
                    } else if is_corner {
                        -0.12
                    } else {
                        -0.06
                    }
                }
                crate::OffensiveRole::HighPostHub => {
                    if is_elbow_or_high {
                        0.16
                    } else if is_perimeter_arc && !is_corner {
                        0.05
                    } else {
                        -0.04
                    }
                }
                crate::OffensiveRole::CornerSpacer => {
                    if is_corner {
                        0.14
                    } else if is_perimeter_arc {
                        0.05
                    } else {
                        -0.08
                    }
                }
                crate::OffensiveRole::MovementShooter => {
                    if is_perimeter_arc && !is_corner {
                        0.12
                    } else if is_corner {
                        0.06
                    } else {
                        -0.08
                    }
                }
                crate::OffensiveRole::PopStretchBig => {
                    if is_perimeter_arc {
                        0.10
                    } else if is_elbow_or_high {
                        0.06
                    } else {
                        -0.04
                    }
                }
                crate::OffensiveRole::PrimaryInitiator | crate::OffensiveRole::SecondaryCreator => {
                    if is_perimeter_arc && !is_corner {
                        0.10
                    } else if is_dunker_or_paint {
                        -0.10
                    } else {
                        0.0
                    }
                }
            };
            terminal_vals[i] = eval_spot_epv(rxy, true).0 + role_prior;
        }

        // 2. 在身体坐标系 0.45s 物理可达速度盘 R(x, v, tau) 上求解 Bellman 一步最优控制
        const MPC_TAU_S: f64 = 0.45;
        let reachable = sample_reachable_velocity_disk(
            my_xy, my_vel, my_max_spd, my_max_acc, MPC_TAU_S, nav_bounds, attack_dir,
        );
        let dv_scale = (my_max_acc * MPC_TAU_S).max(1.0);
        let mut best_idx = 0usize;
        let mut best_j = f32::NEG_INFINITY;
        let mut stop_j = 0.0_f32;

        for (idx, &(x_next, v_next)) in reachable.iter().enumerate() {
            let (v_now_raw, next_min_mate_end) = eval_spot_epv(x_next, false);
            // 连续时域最近逼近点（CPA）物理防穿插：检验 [0, MPC_TAU_S] 整段轨迹是否逼近或斜穿队友，
            // 使弧线绕行从速度盘连续优化中自然涌现，而非只看 0.45s 终点导致直线穿人
            let vx_seg = (x_next[0] - my_xy[0]) / MPC_TAU_S;
            let vy_seg = (x_next[1] - my_xy[1]) / MPC_TAU_S;
            let mut cpa_pen = 0.0_f32;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let ts = &belief.actors[t_slot];
                let rx0 = my_xy[0] - ts.pos_xy[0];
                let ry0 = my_xy[1] - ts.pos_xy[1];
                let rvx = vx_seg - ts.vel_xy[0];
                let rvy = vy_seg - ts.vel_xy[1];
                let rv2 = rvx * rvx + rvy * rvy;
                if rv2 > 1.0e-4 {
                    let t_cpa = (-(rx0 * rvx + ry0 * rvy) / rv2).clamp(0.0, MPC_TAU_S);
                    if t_cpa > 0.02 {
                        let d_cpa = libm::hypot(rx0 + rvx * t_cpa, ry0 + rvy * t_cpa);
                        if d_cpa < 2.15 {
                            let pen = (((2.15 - d_cpa) / 1.0) as f32).powi(2) * 0.65;
                            cpa_pen = cpa_pen.max(pen.min(1.10));
                        }
                    }
                }
            }
            let v_now = v_now_raw - cpa_pen;
            let next_min_mate = next_min_mate_end;
            // 连续空间 Bellman 完备性：前场任意落点 x_next（dt_go = 0，终端价值 = v_now）本身就是合法终端态；
            // 后场不可作为半场进攻终端点（必须向前场终端区推进）
            let mut v_go = if x_next[0] * attack_dir > 0.5 {
                v_now
            } else {
                f32::NEG_INFINITY
            };
            for g in 0..terminal_count {
                let dt_go = kinematic_arrival_time_s(
                    x_next,
                    v_next,
                    terminal_regions[g],
                    my_max_spd,
                    my_max_acc,
                ) as f32;
                let u_go = terminal_vals[g] - 0.22 * dt_go;
                if u_go > v_go {
                    v_go = u_go;
                }
            }
            let dv = libm::hypot(v_next[0] - my_vel[0], v_next[1] - my_vel[1]);
            let dv_norm = (dv / dv_scale) as f32;
            let effort_pen = dv_norm * dv_norm * 0.022;
            let crowd_urgency = ((2.85 - cur_min_mate.min(next_min_mate)) / 1.15).clamp(0.0, 1.0) as f32;
            let w_now = 0.35 + 0.40 * crowd_urgency;
            let j = w_now * v_now + (1.0 - w_now) * v_go - effort_pen;
            if idx == 0 {
                stop_j = j;
            }
            if j > best_j + 1.0e-6 {
                best_j = j;
                best_idx = idx;
            }
        }

        let (best_next, best_vel) = reachable[best_idx];
        let best_spd = libm::hypot(best_vel[0], best_vel[1]);
        // 牛顿制动距离前馈（L1 停车控制器的精确逆映射）：x_cmd = x_next + (|v*| / (2 * a_max)) * v*
        // 保证 L1 忠实跟踪 MPC 最优速度 v* 而不在 0.45s 前瞻点处提前触发减速制动；v*=0 时自动退化为原地停步
        let brake_lead_s = best_spd / (2.0 * my_max_acc);
        let (cmd_x, cmd_y) = nav_bounds.clamp(
            best_next[0] + best_vel[0] * brake_lead_s,
            best_next[1] + best_vel[1] * brake_lead_s,
        );
        let best_spot = [cmd_x, cmd_y];

        let sc_hold_feasible = sc_ds >= 20;
        let hold_base = if sc_hold_feasible {
            base_v
        } else {
            base_v * 0.85
        };
        // 仅当物理速度盘最优解本身就是原地静立（v*=0）时省略 Relocate；否则同时输出 Relocate 与 HoldSpace，
        // 交由统一策略层（policy.rs）的切换代价与迟滞平滑裁决，杜绝候选突然消失导致的 Relocate<->HoldSpace 高频抖动
        let stay_at_opt =
            !my_in_backcourt && !need_separate && !cur_in_drive_lane && best_idx == 0 && best_spd < 0.35;
        let screen_defer = if screen_completed { 0.45_f32 } else { 0.0_f32 };

        // 若当前正为目标队友架设有效掩护（未完成拆出），与掩护受益人贴肩是战术本意，
        // 不应触发面向受益人的紧急空间逃离（spacing_rescue），避免持球人刚借掩护启动就被掩护人自己“躲开”；
        // 若仍有其他非受益人队友贴身拥挤（< 2.55m），则照常触发空间解围。
        let holding_screen_now =
            self.state.players[usize::from(roster)].action_state == PlayerActionState::SetScreen;
        let screen_beneficiary = self.player_harnesses[slot].intent.target_slot;
        let rescue_min_mate = if holding_screen_now && !screen_completed {
            let mut min_other = 99.0_f64;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot
                    || t_slot == usize::from(screen_beneficiary)
                    || !belief.actors[t_slot].active
                {
                    continue;
                }
                let d = libm::hypot(
                    my_xy[0] - belief.actors[t_slot].pos_xy[0],
                    my_xy[1] - belief.actors[t_slot].pos_xy[1],
                );
                if d < min_other {
                    min_other = d;
                }
            }
            min_other
        } else {
            cur_min_mate
        };
        let spacing_rescue = if rescue_min_mate < 2.55 {
            let gap = (best_j - stop_j).max(0.0);
            let sev = ((2.55 - rescue_min_mate) / 1.15).clamp(0.0, 1.0) as f32;
            (gap * 0.55 + sev * 0.35).min(0.65)
        } else {
            0.0
        };
        if !stay_at_opt {
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: best_spot,
                expected_value: (hold_base + (best_j * 0.40).clamp(-0.45, 0.30) + spacing_rescue).max(0.05),
                spacing_value: 0.0,
                coach_alignment: 0.0,
                risk_cost: 0.02 + screen_defer,
                commit_ticks: 8,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED,
            });
        }
        // 同货币保留当前站位基准候选（零硬冻结加成，仅当当前站位本身就是连续最优点时胜出）
        let hold_risk = if self.geom.is_out_of_bounds(my_xy[0], my_xy[1]) {
            0.65_f32
        } else if my_in_backcourt {
            0.45_f32
        } else if need_separate || cur_in_drive_lane {
            0.35_f32
        } else {
            0.02_f32
        };
        out.push(Affordance {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: my_xy,
            expected_value: (hold_base + (stop_j * 0.40).clamp(-0.45, 0.30)).max(0.05),
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: hold_risk + screen_defer,
            commit_ticks: 8,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED
                | abort_flags::HANDLER_DRIVING
                | abort_flags::SPACE_COMPROMISED,
        });
    }
}
