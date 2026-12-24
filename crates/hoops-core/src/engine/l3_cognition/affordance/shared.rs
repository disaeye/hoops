//! L3 可供性子模块共享层：纯只读几何/走廊/传球路线/间距辅助函数与 0-alloc 栈上 `Copy` 上下文。
//!
//! 严格遵守 DAG 叶子节点约束：本模块不依赖 `on_ball` / `off_ball` / `defense`。

use crate::config_ir::{BadgeDef, CompiledPlayerSnapshot, ShotKinematicsConfigV1};
use crate::engine::l2_rules::shot_execution::shot_contest_3d;
use crate::engine::l3_cognition::advantage::{AdvantageState, CourtSituation};
use crate::engine::l3_cognition::defensive_shell::ShellAssignment;
use crate::engine::l3_cognition::harness::PublicCue;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use crate::physics::{CourtGeometry, PlayableBounds};
use crate::resolve::{
    apply_badges_for_hook, assess_defender_contest_kinematics, compute_imbalance_logit_pen,
    compute_shot_probabilities, shot_form_in_context, weak_hand_finish, ShotEvalInputs, ShotForm,
};
use crate::tunables::EngineTunables;
use crate::{TakeoffKinematicsSnapshot, WorldBelief};
use hoops_spec::AttrIdx;

/// 联盟基准全回合期望得分（含转换快攻与二次进攻，用于球权转换/断球/前场篮板完整回合价值锚点）。
pub(super) const BASE_POSS_EPV: f32 = 1.15;

/// 联盟基准半场落位中性回合期望得分（单位：分；半场中性回合均值 ~1.00 PPP，
/// 杜绝把含转换的 1.16 误当成阵地重置底价而饿死中距离/抛投/突破终结）。
pub(super) const HALFCOURT_BASE_EPV: f32 = 1.00;

/// 基准前场篮板率（用于将投篮未进的二次进攻机会折算为期望得分，单位：概率）。
pub(super) const BASE_OREB_RATE: f32 = 0.25;

/// 剩余进攻时间下继续回合的最优停时保留价值（Optimal-Stopping Reservation Value，单位：分，0-alloc）。
/// - 早段（`>= 15.0s`）：保留时间期权价值 `BASE_POSS_EPV`（`1.15`，只出手真正优质的空位/转换/篮下机会，不乱投低效早攻）；
/// - 中段（`15.0s -> 8.5s`）：平滑降至半场中性阈值 `HALFCOURT_BASE_EPV`（`1.00`，让高质量两分/抛投/突破/背身自然赢过盲目回传）；
/// - 末段（`8.5s -> 1.2s`）：随剩余时间平滑归零，自然过滤超时不可行动作。
#[inline]
pub(super) fn clock_reset_value(sc_ds: u16) -> f32 {
    if sc_ds <= 12 {
        0.0
    } else if sc_ds >= 150 {
        BASE_POSS_EPV
    } else if sc_ds >= 85 {
        let t = (f32::from(sc_ds) - 85.0) / 65.0;
        HALFCOURT_BASE_EPV + (BASE_POSS_EPV - HALFCOURT_BASE_EPV) * t
    } else {
        HALFCOURT_BASE_EPV * ((f32::from(sc_ds) - 12.0) / 73.0)
    }
}

/// 局势感知的回合重置保留价值（单位：分，0-alloc）：
/// - `Transition`：转换未落位时延续推进期权价值略高（`1.03x`），仍低于空位上篮/空位三分；
/// - `NeutralSet` / `LateClock`：标准最优停时保留曲线（`1.00x`）；
/// - `AdvantageLive`：优势已撬动时放弃优势重来价值温和折损（`0.95x`），鼓励果断终结或惩罚空位。
#[inline]
pub(super) fn situation_reset_value(sc_ds: u16, situation: CourtSituation) -> f32 {
    let base = clock_reset_value(sc_ds);
    match situation {
        CourtSituation::Transition => base * 1.03,
        CourtSituation::NeutralSet | CourtSituation::LateClock => base,
        CourtSituation::AdvantageLive => base * 0.95,
    }
}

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
    pub adv: AdvantageState,
    pub no_adv_against_wall: f32,
    pub corridor: RimCorridorScan,
    pub three_attr: f32,
    pub speed_attr: f32,
    pub handle_attr: f32,
    pub strength_attr: f32,
    pub draw_foul_attr: f32,
    pub ft_pct: f32,
    pub height_cm: f32,
    pub pass_age: u32,
    pub closeout_blowby: f32,
    pub is_gathered: bool,
    pub nearby_screener_xy: Option<[f64; 2]>,
    pub approaching_screener: bool,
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
    pub eff_matchups: [u8; 5],
    pub shell: ShellAssignment,
    pub adv: AdvantageState,
    pub handler_shot_epv: f32,
    pub my_off_shot_epv: f32,
}


/// 仅通过 `WorldBelief` 扫描最近防守人与方向性护框走廊（Directional Rim-Protection Corridor）。
#[inline]
pub(super) fn scan_rim_corridor(
    belief: &WorldBelief,
    def_idx: usize,
    my_xy: [f64; 2],
    rim_xy: (f64, f64),
    dist_rim: f64,
    def_reach_bonus_m: &[f64; 5],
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
    let mut close_def_count = 0u8;
    for (d_pos, &reach_bonus) in def_reach_bonus_m.iter().enumerate() {
        let d_slot = def_idx * 5 + d_pos;
        let ds = &belief.actors[d_slot];
        if !ds.active {
            continue;
        }
        let dx = ds.pos_xy[0] - my_xy[0];
        let dy = ds.pos_xy[1] - my_xy[1];
        let d = libm::hypot(dx, dy);
        if d < nearest_def_d {
            nearest_def_d = d;
            nearest_def_slot = d_slot as u8;
            nearest_def_xy = ds.pos_xy;
            nearest_def_vel = ds.vel_xy;
        }
        // 前向有效干扰距离：落后在持球人身后的追防者不产生正面护框压迫
        if d < 1.85 + reach_bonus * 0.65 {
            close_def_count += 1;
        }
    }

    RimCorridorScan {
        rim_ux,
        rim_uy,
        nearest_def_d,
        nearest_def_slot,
        nearest_def_xy,
        nearest_def_vel,
        close_def_count,
    }
}

/// 计算传球走廊最近防守人垂直距离与接球点最近防守人距离（截断风险评估）。
#[inline]
pub(in crate::engine::l3_cognition) fn scan_pass_lane(
    belief: &WorldBelief,
    def_idx: usize,
    my_xy: [f64; 2],
    lead_xy: [f64; 2],
    pass_dist: f64,
    flight_time_s: f64,
) -> (f64, f64) {
    if !pass_dist.is_finite() || pass_dist <= 1.0e-4 {
        return (99.0, 99.0);
    }
    let dt = if flight_time_s.is_finite() {
        flight_time_s.max(0.0)
    } else {
        0.0
    };
    let mut min_lane_def = 99.0_f64;
    let mut target_def_at_catch = 99.0_f64;
    let inv_pd = 1.0 / pass_dist;
    let pux = (lead_xy[0] - my_xy[0]) * inv_pd;
    let puy = (lead_xy[1] - my_xy[1]) * inv_pd;
    let dt_r = dt.min(0.22);
    let active_close_m = ((dt - 0.22).max(0.0) * 3.0).min(3.4);
    for d_pos in 0..5 {
        let d_slot = def_idx * 5 + d_pos;
        let ds = &belief.actors[d_slot];
        if !ds.active {
            continue;
        }
        // 牛顿运动学接球瞬间分离度（无重复扣减）：
        // (1) 0.22s 反应延迟内沿原速度滑行 + 反应后按 3.0 m/s 主动向接球点闭合；
        // (2) 若防守人本就贴身跟随切入者同速奔跑，按原速度外推至 t + dt；取两者较小值。
        let d_mom = libm::hypot(
            ds.pos_xy[0] + ds.vel_xy[0] * dt_r - lead_xy[0],
            ds.pos_xy[1] + ds.vel_xy[1] * dt_r - lead_xy[1],
        );
        let td_close = (d_mom - active_close_m).max(0.0);
        let td_vel = libm::hypot(
            ds.pos_xy[0] + ds.vel_xy[0] * dt - lead_xy[0],
            ds.pos_xy[1] + ds.vel_xy[1] * dt - lead_xy[1],
        );
        let td = td_close.min(td_vel);
        if td < target_def_at_catch {
            target_def_at_catch = td;
        }
        let vx = ds.pos_xy[0] + ds.vel_xy[0] * dt_r - my_xy[0];
        let vy = ds.pos_xy[1] + ds.vel_xy[1] * dt_r - my_xy[1];
        let proj = vx * pux + vy * puy;
        if proj > 0.45 && proj < pass_dist - 0.4 {
            let raw_perp = libm::fabs(vx * puy - vy * pux);
            // 近出手点平滑过渡（0.85..=1.65m）：出手近端飞行时间远低于反应时，主防难以横移截断；
            // 中远端随飞行时间动态扩展防守人跨步截断带宽，消除 1.35m 处的阶跃跳变。
            let near_passer_fade = ((1.65 - proj) / 0.80).clamp(0.0, 1.0);
            let lane_shift = ((dt - 0.35).max(0.0) * 1.15).min(0.85) * (1.0 - near_passer_fade);
            let eff_perp = (raw_perp + 0.55 * near_passer_fade - lane_shift).max(0.0);
            if eff_perp < min_lane_def {
                min_lane_def = eff_perp;
            }
        }
    }
    (min_lane_def, target_def_at_catch)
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
    let side_y = if my_xy[1] > 0.0 || (my_xy[1] == 0.0 && attack_dir > 0.0) {
        clear_y
    } else {
        -clear_y
    };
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

/// L3 单真值源投篮物理评估结果（严格复用 L2 `resolve::compute_shot_probabilities`，0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(super) struct BeliefShotEval {
    pub p_make_clean: f32,
    pub p_clean_make: f32,
    pub p_and1: f32,
    pub p_foul_miss: f32,
    pub p_blk_tov: f32,
    pub c_geom: f32,
    pub imbalance_pen: f32,
    pub epv_pts: f32,
    pub form: ShotForm,
}

/// 严格基于局部 `WorldBelief` 与 L2 同一套 `resolve::compute_shot_probabilities` 评估投篮真实物理 EPV。
///
/// 彻底消除 L3 手写近似公式与 L2 物理结算之间的“双真值分裂”：
/// - 仅消费 `WorldBelief` 中可观测的防守人位置/速度/朝向（零读心、0-alloc）；
/// - 统一计入 `shot_contest_3d`、动态扑防缩放、防守徽章、`ShotKinematicsConfigV1` 起跳失衡惩罚、
///   体力惩罚、投篮徽章、造犯规罚球期望与封盖失误风险。
#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn eval_belief_shot_epv(
    geom: &CourtGeometry,
    tunables: &EngineTunables,
    badges: &[BadgeDef],
    shot_kinematics: Option<&ShotKinematicsConfigV1>,
    belief: &WorldBelief,
    def_lineup_slots: &[u8; 5],
    def_roster: &[CompiledPlayerSnapshot],
    def_idx: usize,
    shooter_snap: &CompiledPlayerSnapshot,
    shooter_xy: [f64; 2],
    shooter_vel: [f64; 2],
    shooter_facing_rad: f64,
    attack_dir: f64,
    is_catch_and_shoot: bool,
    is_post_up: bool,
    windup_horizon_s: f64,
    fatigue_penalty: f64,
    rhythm_score: f64,
    assist_quality: f64,
    clutch: bool,
) -> BeliefShotEval {
    let ox = shooter_xy[0];
    let oy = shooter_xy[1];
    let dist_rim = geom.dist_to_rim(ox, oy, attack_dir);
    let is_three = geom.is_three_pointer(ox, oy, attack_dir);
    let zone = geom.shot_zone(ox, oy, attack_dir);
    let form = shot_form_in_context(shooter_snap, dist_rim, oy, is_catch_and_shoot, is_post_up);
    let rim_xy = geom.rim_xy(attack_dir);

    let base_release_z_m = shooter_snap.physical.shot_release_base_z_m();
    let release_z = base_release_z_m
        + match form {
            ShotForm::Dunk => 0.50,
            ShotForm::Layup => 0.40,
            ShotForm::Floater => 0.36,
            ShotForm::Jumper => 0.32,
        };

    // 仅从 WorldBelief 扫描在场防守人，外推 windup_horizon_s 后的物理干扰（与 L2 shot_contest_3d 同源）
    let mut contest = [0.0_f64; 2];
    let mut min_def_d = 99.0_f64;
    let mut primary_def_int = 70.0_f64;
    let mut primary_def_blk = 65.0_f64;
    let horizon = windup_horizon_s.clamp(0.0, 1.25);
    for (d_pos, &dr) in def_lineup_slots.iter().enumerate() {
        let d_slot = def_idx * 5 + d_pos;
        let ds = &belief.actors[d_slot];
        if !ds.active || dr == ROSTER_IDX_NONE {
            continue;
        }
        let Some(d_snap) = def_roster.get(usize::from(dr) % 15) else {
            continue;
        };
        // 防守人在风摆/传球窗口内的保守闭合位移：严格限制在原逼近侧且不穿透 0.42m 最小贴防间距
        let dx0 = ox - ds.pos_xy[0];
        let dy0 = oy - ds.pos_xy[1];
        let d0 = libm::hypot(dx0, dy0);
        // 真实防守闭合推演：扣除人类反应延迟(0.22s)后，防守人按自身速度/横移主动向出手点闭合，
        // 避免静止防守人在突破/干拔前推窗口(>0.35s)内被误判为“冻结木桩”。
        let def_spd =
            crate::engine::l1_physics::kinematics::defender_closeout_speed_mps(tunables, d_snap);
        let dt_react_close = (horizon - 0.22).max(0.0);
        let mom_x = ds.pos_xy[0] + ds.vel_xy[0] * horizon.min(0.22) * 0.65;
        let mom_y = ds.pos_xy[1] + ds.vel_xy[1] * horizon.min(0.22) * 0.65;
        let mdx = ox - mom_x;
        let mdy = oy - mom_y;
        let md = libm::hypot(mdx, mdy);
        let close_step = (def_spd * dt_react_close).min((md - 0.42).max(0.0));
        let (pred_x, pred_y) = if md > 1.0e-4 && close_step > 0.0 {
            (
                mom_x + (mdx / md) * close_step,
                mom_y + (mdy / md) * close_step,
            )
        } else {
            (mom_x, mom_y)
        };
        let pdx = ox - pred_x;
        let pdy = oy - pred_y;
        let d_pred = libm::hypot(pdx, pdy);
        let same_side = pdx * dx0 + pdy * dy0 > 0.0;
        let (dx_eff, dy_eff, d_eff) = if !same_side && d0 > 1.0e-6 {
            // 闭合外推越过出手点：回收到原逼近侧 0.42m 贴防位置，绝不翻转干扰方向
            let scale = 0.42_f64.min(d0) / d0;
            (dx0 * scale, dy0 * scale, d0 * scale)
        } else if same_side && d_pred < d0 {
            if d_pred < 0.42 && d_pred > 1.0e-6 {
                let scale = 0.42 / d_pred;
                (pdx * scale, pdy * scale, 0.42)
            } else if d_pred <= 1.0e-6 && d0 > 1.0e-6 {
                let scale = 0.42_f64.min(d0) / d0;
                (dx0 * scale, dy0 * scale, d0 * scale)
            } else {
                (pdx, pdy, d_pred)
            }
        } else {
            (dx0, dy0, d0)
        };
        if d_eff < min_def_d {
            min_def_d = d_eff;
            primary_def_int = f64::from(d_snap.attributes[AttrIdx::InteriorDefense]);
            primary_def_blk = f64::from(d_snap.attributes[AttrIdx::Block]);
        }
        let is_contest_jump = ds.action_cue == PlayerActionState::ContestJump as u8;
        // 与 L2 shot_execution / shot_flight 同源：优先使用观测到的真实腾空高度 ds.z_m，
        // 仅在 L2 起跳封盖触发距离（<= IN_FLIGHT_CONTEST_TRIGGER_DIST_M）且风摆窗口足够时预测起跳抬升。
        let pred_z_m = if ds.z_m > 0.01 {
            ds.z_m
        } else if d_eff <= crate::engine::l2_rules::shot_flight::IN_FLIGHT_CONTEST_TRIGGER_DIST_M
            && horizon >= 0.25
        {
            let dt_air = (horizon - 0.20).clamp(0.0, 0.22);
            let vz0 = crate::engine::l2_rules::shot_execution::defender_contest_takeoff(f64::from(
                d_snap.attributes[AttrIdx::Vertical],
            ));
            (vz0 * dt_air - 0.5 * crate::model::GRAVITY_M_S2 * dt_air * dt_air).clamp(0.0, 0.35)
        } else {
            0.0
        };
        let hand_z = crate::engine::l2_rules::shot_execution::defender_contest_hand_z_m(
            d_snap.physical.standing_reach_cm,
            pred_z_m,
            is_contest_jump,
        );
        let mut pressure = shot_contest_3d((dx_eff, dy_eff), release_z, hand_z, ds.facing_rad);
        if shot_kinematics.is_some() {
            let assess = assess_defender_contest_kinematics(
                (ox - dx_eff, oy - dy_eff),
                (ds.vel_xy[0], ds.vel_xy[1]),
                ds.facing_rad,
                ds.z_m,
                ds.vz_m_s,
                (ox, oy),
            );
            pressure *= assess.contest_scale;
        }
        pressure = apply_badges_for_hook(
            pressure,
            if dist_rim <= 3.0 { 5 } else { 4 },
            &d_snap.badge_indices,
            badges,
        );
        if pressure > contest[0] {
            contest = [pressure, contest[0]];
        } else if pressure > contest[1] {
            contest[1] = pressure;
        }
    }
    let c_geom = (contest[0]
        + if dist_rim <= 3.0 {
            contest[1] * 0.35
        } else {
            0.0
        })
    .min(1.0);

    // 预测 GroundPrep 制动/转向后的起跳失衡惩罚（与 L2 ShotKinematicsConfigV1 完全同源）
    let imbalance_logit_pen = if let Some(skc) = shot_kinematics {
        let cur_spd = libm::hypot(shooter_vel[0], shooter_vel[1]);
        let prep_s = if is_catch_and_shoot { 0.24 } else { 0.20 };
        let residual_spd = (cur_spd - skc.prep_brake_decel_m_s2 * prep_s).max(0.0);
        let desired_yaw = libm::atan2(rim_xy.1 - oy, rim_xy.0 - ox);
        let yaw_err = crate::physics::wrap_angle_pi(desired_yaw - shooter_facing_rad).abs();
        let residual_yaw = (yaw_err - skc.prep_yaw_rate_rad_s * prep_s).max(0.0);
        let snap = TakeoffKinematicsSnapshot {
            takeoff_tick: 0,
            horiz_speed_m_s: residual_spd,
            facing_err_rad: residual_yaw,
        };
        compute_imbalance_logit_pen(snap, form, is_catch_and_shoot, skc)
    } else {
        0.0
    };

    let inp = ShotEvalInputs {
        clutch,
        assist_quality,
        form,
        weak_hand_finish: weak_hand_finish(shooter_snap.physical.dominant_hand, oy, attack_dir),
        zone,
        is_three,
        dist_to_rim_m: dist_rim,
        is_catch_and_shoot,
        c_geom,
        backboard_angle_factor: if form == ShotForm::Dunk {
            0.0
        } else {
            geom.backboard_angle_factor(ox, oy, attack_dir, is_three)
        },
        fatigue_penalty,
        rhythm_score,
        release_foul: false,
        allow_release_block: crate::engine::l2_rules::shot_execution::can_release_block(
            zone, min_def_d, c_geom,
        ),
        imbalance_logit_pen,
    };
    let probs = compute_shot_probabilities(
        shooter_snap,
        tunables,
        badges,
        inp,
        primary_def_int,
        primary_def_blk,
    );
    let pts = if is_three { 3.0 } else { 2.0 };
    let ft_pct = (0.55 + f64::from(shooter_snap.attributes[AttrIdx::FreeThrow]) / 99.0 * 0.38)
        .clamp(0.55, 0.93);
    // L2 飞行阶段封盖折扣（严格调用 L2 shot_flight SSOT，覆盖 <= 5.5m 两分手轨扫掠窗口）
    let p_flight_blk = crate::engine::l2_rules::shot_flight::estimate_flight_block_prob(
        dist_rim, is_three, c_geom,
    );
    let epv_pts = (1.0 - p_flight_blk)
        * (probs.p_clean_make * pts
            + probs.p_and1 * (pts + ft_pct)
            + probs.p_foul_miss * (pts * ft_pct));

    BeliefShotEval {
        p_make_clean: probs.p_make_clean as f32,
        p_clean_make: probs.p_clean_make as f32,
        p_and1: probs.p_and1 as f32,
        p_foul_miss: probs.p_foul_miss as f32,
        p_blk_tov: probs.p_blk_tov as f32,
        c_geom: c_geom as f32,
        imbalance_pen: imbalance_logit_pen as f32,
        epv_pts: epv_pts as f32,
        form,
    }
}

/// 闭式物理到达时间估算（秒，0-alloc、严格 180° 旋转对称）：
/// 计入当前速度矢量 `my_vel` 沿目标方向的逆向制动与折返距离、横向动量偏转时间，以及前向加速/巡航行程。
/// 用于为连续价值/风险场提供真实的动力学切换代价，自然抑制高频折返抖动。
#[inline]
pub(in crate::engine::l3_cognition) fn kinematic_arrival_time_s(
    my_xy: [f64; 2],
    my_vel: [f64; 2],
    target_xy: [f64; 2],
    max_spd: f64,
    max_acc: f64,
) -> f64 {
    let dx = target_xy[0] - my_xy[0];
    let dy = target_xy[1] - my_xy[1];
    let dist = libm::hypot(dx, dy);
    let vmax = max_spd.max(1.0);
    let amax = max_acc.max(1.0);
    if dist < 1.0e-4 {
        // 停在原地仍需制动当前速度
        let cur_spd = libm::hypot(my_vel[0], my_vel[1]);
        return (cur_spd / amax) * 0.5;
    }
    let ux = dx / dist;
    let uy = dy / dist;
    let v_par = my_vel[0] * ux + my_vel[1] * uy;
    let vx_perp = my_vel[0] - v_par * ux;
    let vy_perp = my_vel[1] - v_par * uy;
    let v_perp = libm::hypot(vx_perp, vy_perp);

    // 1. 若当前速度背离目标，须先制动再反向加速，产生额外制动时间与折返距离
    let (t_brake, d_eff, v0) = if v_par < 0.0 {
        let tb = (-v_par) / amax;
        let d_rev = (v_par * v_par) / (2.0 * amax);
        (tb, dist + d_rev, 0.0)
    } else {
        (0.0, dist, v_par.min(vmax))
    };

    // 2. 横向动量偏转时间（受地面最大加速度约束）
    let t_turn = (v_perp / amax) * 0.65;

    // 3. 前向梯形/三角形速度剖面闭式时间
    let d_to_vmax = ((vmax * vmax - v0 * v0).max(0.0)) / (2.0 * amax);
    let t_fwd = if d_eff >= d_to_vmax {
        (vmax - v0) / amax + (d_eff - d_to_vmax) / vmax
    } else {
        let v_peak = libm::sqrt((v0 * v0 + 2.0 * amax * d_eff).max(0.0));
        (v_peak - v0) / amax
    };
    t_brake + t_turn + t_fwd
}

#[cfg(test)]
mod pass_lane_tests {
    use super::*;

    #[test]
    fn close_on_ball_defender_does_not_falsely_block_angled_kickout_while_mid_lane_defender_does() {
        let mut belief = WorldBelief::default();
        // Close-in defender at proj = 0.85m, perp = 0.50m from passer (release zone < 1.35m)
        belief.actors[5].active = true;
        belief.actors[5].pos_xy = [0.85, 0.50];
        let (close_lane_d, _) = scan_pass_lane(&belief, 1, [0.0, 0.0], [6.0, 0.0], 6.0, 0.40);
        assert!(
            close_lane_d >= 1.0,
            "angled kickout past close-in on-ball defender should not trigger <0.9m 50% steal (got {close_lane_d:.2})"
        );

        // Mid-lane defender at proj = 3.0m, perp = 0.50m (full reaction window)
        belief.actors[5].pos_xy = [3.0, 0.50];
        let (mid_lane_d, _) = scan_pass_lane(&belief, 1, [0.0, 0.0], [6.0, 0.0], 6.0, 0.35);
        assert!((mid_lane_d - 0.50).abs() < 1e-6);
    }

    #[test]
    fn velocity_tracked_defender_keeps_tight_catch_separation_on_moving_receiver() {
        let mut belief = WorldBelief::default();
        // Receiver at (4.0, 0.0) moving at (+4.0, 0.0) -> lead_xy at t+0.4s is (5.6, 0.0).
        // Defender runs shoulder-to-shoulder at (4.0, 0.65) with same velocity (+4.0, 0.0).
        belief.actors[5].active = true;
        belief.actors[5].pos_xy = [4.0, 0.65];
        belief.actors[5].vel_xy = [4.0, 0.0];
        let (_, target_def) = scan_pass_lane(&belief, 1, [0.0, 0.0], [5.6, 0.0], 5.6, 0.40);
        assert!(
            target_def < 0.70,
            "defender running shoulder-to-shoulder with receiver must stay tight at catch time (got {target_def:.2}m)"
        );
    }

    #[test]
    fn kinematic_arrival_time_penalizes_reversal_and_is_180_symmetric() {
        let t_fwd = kinematic_arrival_time_s([0.0, 0.0], [5.0, 0.0], [4.0, 0.0], 7.5, 8.0);
        let t_rev = kinematic_arrival_time_s([0.0, 0.0], [-5.0, 0.0], [4.0, 0.0], 7.5, 8.0);
        assert!(
            t_rev > t_fwd + 0.8,
            "reversing from 5 m/s must cost >0.8s more than continuing forward: fwd={t_fwd:.3}, rev={t_rev:.3}"
        );
        let t_a = kinematic_arrival_time_s([2.5, -1.3], [3.2, 1.4], [-3.1, 4.2], 7.5, 8.0);
        let t_b = kinematic_arrival_time_s([-2.5, 1.3], [-3.2, -1.4], [3.1, -4.2], 7.5, 8.0);
        assert!(
            (t_a - t_b).abs() < 1e-12,
            "kinematic_arrival_time_s must be exact 180-deg symmetric: {t_a} vs {t_b}"
        );
    }
}
