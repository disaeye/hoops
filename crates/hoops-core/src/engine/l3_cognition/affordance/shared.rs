//! L3 可供性子模块共享层：纯只读几何/走廊/传球路线/间距辅助函数与 0-alloc 栈上 `Copy` 上下文。
//!
//! 严格遵守 DAG 叶子节点约束：本模块不依赖 `on_ball` / `off_ball` / `defense`。

use crate::config_ir::CompiledPlayerSnapshot;
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::defensive_shell::ShellAssignment;
use crate::engine::l3_cognition::harness::PublicCue;
use crate::engine::l4_coach::coach_intent::OffensiveRole;
use crate::enums::PlayerActionState;
use crate::physics::{CourtGeometry, PlayableBounds};
use crate::WorldBelief;
use hoops_spec::AttrIdx;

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

/// 方向性护框走廊（Directional Rim-Protection Corridor）与最近防守人扫描结果（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
pub(super) struct RimCorridorScan {
    pub rim_ux: f64,
    pub rim_uy: f64,
    pub nearest_def_d: f64,
    pub nearest_def_slot: u8,
    pub nearest_def_xy: [f64; 2],
    pub nearest_def_vel: [f64; 2],
    pub nearest_front_def_d: f64,
    pub shoot_corridor_protectors: u8,
    pub paint_rim_protectors: u8,
    pub corridor_contest: f32,
    pub close_def_count: u8,
}

/// 持球人可供性提取的共享只读上下文（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
pub(super) struct OnBallCtx {
    pub slot: usize,
    pub roster: u8,
    pub off_idx: usize,
    pub def_idx: usize,
    pub attack_dir: f64,
    pub rim_xy: (f64, f64),
    pub my_xy: [f64; 2],
    pub nav_bounds: PlayableBounds,
    pub dist_rim: f64,
    pub my_in_backcourt: bool,
    pub bc_urgency: f32,
    pub sc_ds: u16,
    pub max_shoot_range: f64,
    pub is_three: bool,
    pub adv: AdvantageState,
    pub urgency: f32,
    pub no_adv_against_wall: f32,
    pub corridor: RimCorridorScan,
    pub three_attr: f32,
    pub mid_attr: f32,
    pub fin_attr: f32,
    pub speed_attr: f32,
    pub handle_attr: f32,
    pub pass_attr: f32,
    pub strength_attr: f32,
    pub draw_foul_attr: f32,
    pub ft_pct: f32,
    pub height_cm: f32,
    pub pass_age: u32,
    pub def_closing_v: f64,
    pub closeout_blowby: f32,
    pub is_gathered: bool,
    pub nearby_screener_xy: Option<[f64; 2]>,
    pub my_role: OffensiveRole,
    pub zone_weights: [f32; 5],
}

/// 无球进攻空间势场评估摘要（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
pub(super) struct SpacingEval {
    pub cur_spot_val: f32,
    pub cur_min_mate: f64,
    pub my_in_backcourt: bool,
    pub cur_in_drive_lane: bool,
    pub need_separate: bool,
    pub in_bad_midrange: bool,
}

/// 防守可供性提取的共享只读上下文（含壳层分类 `shell`，0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
pub(super) struct DefenseCtx {
    pub slot: usize,
    pub roster: u8,
    pub off_idx: usize,
    pub def_idx: usize,
    pub pos_idx: usize,
    pub attack_dir: f64,
    pub rim_xy: (f64, f64),
    pub my_xy: [f64; 2],
    pub nav_bounds: PlayableBounds,
    pub my_off_slot: usize,
    pub my_off_xy: [f64; 2],
    pub my_off_speed: f32,
    pub shooter_gravity: f32,
    pub handler_slot: usize,
    pub has_handler: bool,
    pub is_on_ball: bool,
    pub handler_xy: [f64; 2],
    pub handler_is_driving: bool,
    pub handler_calling_screen: bool,
    pub handler_screen_target: u8,
    pub my_off_slip_or_roll: bool,
    pub any_roller_visible: bool,
    pub handler_is_shooting: bool,
    pub shell: ShellAssignment,
}

/// 无球协防与假协防决策共享物理度量（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
pub(super) struct HelpDecisionMetrics {
    pub help_iq: f32,
    pub blk: f32,
    pub rim_reachability: f32,
    pub handler_dist_rim: f64,
    pub threat_intensity: f32,
    pub leave_shooter_cost: f32,
    pub def_3s_risk: f32,
    pub rim_helpers_closer: u8,
    pub help_dup_pen: f32,
}

/// 仅通过 `WorldBelief` 扫描最近防守人与方向性护框走廊（Directional Rim-Protection Corridor）。
#[inline]
pub(super) fn scan_rim_corridor(
    belief: &WorldBelief,
    def_idx: usize,
    my_xy: [f64; 2],
    rim_xy: (f64, f64),
    dist_rim: f64,
) -> RimCorridorScan {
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

    RimCorridorScan {
        rim_ux,
        rim_uy,
        nearest_def_d,
        nearest_def_slot,
        nearest_def_xy,
        nearest_def_vel,
        nearest_front_def_d,
        shoot_corridor_protectors,
        paint_rim_protectors,
        corridor_contest,
        close_def_count,
    }
}

/// 计算传球走廊最近防守人垂直距离与接球点最近防守人距离（截断风险评估）。
#[inline]
pub(super) fn scan_pass_lane(
    belief: &WorldBelief,
    def_idx: usize,
    my_xy: [f64; 2],
    lead_xy: [f64; 2],
    pass_dist: f64,
) -> (f64, f64) {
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
    (min_lane_def, target_nearest_def)
}

/// 判断坐标 `pt` 是否落在持球突破走廊内。
#[inline]
pub(super) fn in_drive_corridor(
    handler_is_driving: bool,
    handler_xy: [f64; 2],
    h_ux: f64,
    h_uy: f64,
    h_to_rim_len: f64,
    pt: [f64; 2],
) -> bool {
    if !handler_is_driving {
        return false;
    }
    let vx = pt[0] - handler_xy[0];
    let vy = pt[1] - handler_xy[1];
    let proj = vx * h_ux + vy * h_uy;
    let perp = libm::fabs(vx * h_uy - vy * h_ux);
    proj > -0.4 && proj < h_to_rim_len + 0.6 && perp < 2.35
}

/// 纯身体与能力属性评估掩护资格质量（零位置编号特判）。
#[inline]
pub(super) fn screener_quality(s: &CompiledPlayerSnapshot) -> f32 {
    let h_term = ((s.physical.height_cm as f32 - 190.0) / 30.0).clamp(0.0, 1.0);
    let w_term = ((s.physical.weight_kg as f32 - 84.0) / 36.0).clamp(0.0, 1.0);
    let str_term = f32::from(s.attributes[AttrIdx::Strength]) / 99.0;
    h_term * 0.40 + w_term * 0.25 + str_term * 0.35
}

/// 判断公开动作状态是否为投篮动作（跳投/上篮/扣篮）。
#[inline]
pub(super) fn is_shooting_action_cue(action_cue: u8) -> bool {
    matches!(
        PlayerActionState::from_u8(action_cue),
        Some(PlayerActionState::ShootJumper | PlayerActionState::Layup | PlayerActionState::Dunk)
    )
}

/// 计算 NBA 防守三秒最近点 tap-out 坐标。
#[inline]
pub(super) fn compute_paint_tap_out_xy(
    geom: &CourtGeometry,
    nav_bounds: PlayableBounds,
    my_xy: [f64; 2],
    attack_dir: f64,
) -> [f64; 2] {
    let clear_y = geom.paint_width_m * 0.5 + 1.25 + 0.70;
    let side_y = if my_xy[1] >= 0.0 { clear_y } else { -clear_y };
    let out_x = attack_dir * (geom.half_length_m - geom.paint_length_m - 2.00);
    let d_side = libm::fabs(side_y - my_xy[1]);
    let d_front = libm::fabs(out_x - my_xy[0]);
    let (tx, ty) = if d_side <= d_front {
        nav_bounds.clamp(my_xy[0], side_y)
    } else {
        nav_bounds.clamp(out_x, my_xy[1])
    };
    [tx, ty]
}

/// 判断坐标是否落入底角边底线陷阱区域（严格 180° Home/Away 几何对称）。
#[inline]
pub(super) fn is_in_corner_trap(geom: &CourtGeometry, xy: [f64; 2]) -> bool {
    libm::fabs(xy[0]) > geom.half_length_m - 2.8 && libm::fabs(xy[1]) > geom.half_width_m - 2.2
}
