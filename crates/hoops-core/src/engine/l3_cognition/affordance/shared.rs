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

/// 局势与节奏感知的最优停时保留价值（Optimal-Stopping Reservation Value，单位：分，0-alloc）：
/// - `clock_reset_value(sc_ds)` 给出联盟中性剩余时间保留价值（早段 1.15 -> 中段 1.00 -> 末段归零）；
/// - 面对已落位防线（`def_set_index` 高）且进攻时间充裕（`sc_ds > 95`）时，继续组织/寻觅更优机会具有时间期权价值，
///   该期权价值随教练节奏意图 `coach_pace`（0=慢阵地、1=快节奏）平滑衰减，在转换快攻或残余 <= 9.5s 时自然归零；
/// - `Transition` 延续推进期权略高（`1.03x`），`AdvantageLive` 放弃既得优势重来温和折损（`0.95x`）。
#[inline]
pub(super) fn situation_reset_value(
    sc_ds: u16,
    situation: CourtSituation,
    coach_pace: f32,
    def_set_index: f32,
) -> f32 {
    let base = clock_reset_value(sc_ds);
    // Bellman 最优停时时间期权（Skinner 最优出手阈值）：
    // 进攻时间充裕且面对已落位防线时，剩余多个创造周期使继续回合的保留阈值高于单回合均值 BASE_POSS_EPV，
    // 随剩余时间与教练节奏意图平滑衰减，在转换快攻（def_set_index 低）或残余 <= 9.5s 时自然归零。
    let early_clock_w = libm::sqrtf(((f32::from(sc_ds) - 70.0) / 150.0).clamp(0.0, 1.0));
    let patience_scale = (1.10 - 0.55 * coach_pace.clamp(0.0, 1.0)).clamp(0.40, 1.10);
    let option_premium = 0.28 * patience_scale * early_clock_w * def_set_index.clamp(0.0, 1.0);
    let v = base + option_premium;
    match situation {
        CourtSituation::Transition => base * 1.03,
        CourtSituation::NeutralSet | CourtSituation::LateClock => v,
        CourtSituation::AdvantageLive => v * 0.95,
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

use crate::config_ir::PredicateExpr;
use crate::tactical_ir::{CompiledOffensiveReadRuleSet, OffensiveUtilityBias};

#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct OffensiveReadContext {
    pub bias: OffensiveUtilityBias,
    pub matched_rules: u8,
    pub chained_action_id: Option<u16>,
    pub action_screen_bias: f32,
    pub action_cut_bias: f32,
    pub action_pop_bias: f32,
}

impl Default for OffensiveReadContext {
    fn default() -> Self {
        Self {
            bias: OffensiveUtilityBias {
                pullup_3_bias: 0.0,
                downhill_drive_bias: 0.0,
                short_roll_pass_bias: 0.0,
                pop_out_bias: 0.0,
                post_punish_bias: 0.0,
                weakside_cut_bias: 0.0,
                swing_reset_bias: 0.0,
            },
            matched_rules: 0,
            chained_action_id: None,
            action_screen_bias: 0.0,
            action_cut_bias: 0.0,
            action_pop_bias: 0.0,
        }
    }
}

// Missing observations are not a numerical zero (or a false that Not could
// turn into true). Only a proven true expression may affect a decision.
fn eval_predicate(predicate: &PredicateExpr, context_metrics: &[Option<f64>]) -> Option<bool> {
    match predicate {
        PredicateExpr::All(items) => eval_predicate_group(items, context_metrics, false),
        PredicateExpr::Any(items) => eval_predicate_group(items, context_metrics, true),
        PredicateExpr::Not(inner) => eval_predicate(inner, context_metrics).map(|value| !value),
        PredicateExpr::Cmp {
            subject: 4,
            metric_key,
            op,
            val,
        } => {
            let index = usize::from(metric_key.checked_sub(54)?);
            let lhs = (*context_metrics.get(index)?)?;
            match op {
                0 => Some(lhs < *val),
                1 => Some(lhs <= *val),
                2 => Some(lhs > *val),
                3 => Some(lhs >= *val),
                _ => None,
            }
        }
        PredicateExpr::Cmp { .. } => None,
    }
}

fn eval_predicate_group(
    items: &[PredicateExpr],
    context_metrics: &[Option<f64>],
    decisive: bool,
) -> Option<bool> {
    let mut result = Some(!decisive);
    for item in items {
        match eval_predicate(item, context_metrics) {
            Some(value) if value == decisive => return Some(decisive),
            None => result = None,
            _ => {}
        }
    }
    result
}

pub(in crate::engine) fn evaluate_offensive_read_rules(
    rules: Option<&CompiledOffensiveReadRuleSet>,
    context_metrics: &[Option<f64>],
) -> OffensiveReadContext {
    let Some(rules) = rules else {
        return OffensiveReadContext::default();
    };
    let mut out = OffensiveReadContext::default();
    for rule in &rules.rules {
        if rule
            .predicates
            .iter()
            .all(|predicate| eval_predicate(predicate, context_metrics) == Some(true))
        {
            out.bias.pullup_3_bias += rule.utility_biases.pullup_3_bias;
            out.bias.downhill_drive_bias += rule.utility_biases.downhill_drive_bias;
            out.bias.short_roll_pass_bias += rule.utility_biases.short_roll_pass_bias;
            out.bias.pop_out_bias += rule.utility_biases.pop_out_bias;
            out.bias.post_punish_bias += rule.utility_biases.post_punish_bias;
            out.bias.weakside_cut_bias += rule.utility_biases.weakside_cut_bias;
            out.bias.swing_reset_bias += rule.utility_biases.swing_reset_bias;
            out.matched_rules = out.matched_rules.saturating_add(1);
            out.chained_action_id = out.chained_action_id.or(rule.chain_action);
        }
    }
    out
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
    pub handle_attr: f32,
    pub strength_attr: f32,
    pub draw_foul_attr: f32,
    pub ft_pct: f32,
    pub height_cm: f32,
    pub pass_age: u32,
    pub closeout_blowby: f32,
    pub is_gathered: bool,
    pub nearby_screener_xy: Option<[f64; 2]>,
    pub nearby_screener_slot: Option<usize>,
    pub approaching_screener: bool,
    pub approaching_dho_xy: Option<[f64; 2]>,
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
        if d < crate::physics::pass::close_defender_radius_m(reach_bonus) {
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
    body_half_w: f64,
    corridor_half_w: f64,
) -> bool {
    if !handler_is_driving {
        return false;
    }
    let vx = pt[0] - handler_xy[0];
    let vy = pt[1] - handler_xy[1];
    let proj = vx * h_ux + vy * h_uy;
    let perp = libm::fabs(vx * h_uy - vy * h_ux);
    proj > -body_half_w && proj < h_to_rim_len + 2.0 * body_half_w && perp < corridor_half_w
}

/// 统一掩护人连续能力准入下界（消除各模块身高/力量硬门槛分裂）。
pub(super) const MIN_SCREENER_QUALITY: f32 = 0.44;
/// 持球/无球一步覆盖时间窗（秒）：所有单步可达半径均由真实速度 × 本常量推导。
pub(super) const STEP_REACH_HORIZON_S: f64 = 0.45;
/// 运动学 ETA 除零保护最小移动速度（m/s）。
pub(super) const MIN_KINEMATIC_SPEED_MPS: f64 = 1.0;
/// 同行运动学 ETA 去重滞回容差（10Hz 单拍 0.10s）。
pub(super) const SCREEN_ETA_HYSTERESIS_S: f64 = 0.10;
/// 掩护落位后借掩护攻击最小时间窗（秒）。
pub(super) const POST_SCREEN_ATTACK_WINDOW_S: f64 = 1.8;
/// 已立定架墙后完成借掩护的最小剩余进攻时间窗（秒）。
pub(super) const SCREEN_HOLD_FINISH_WINDOW_S: f64 = 1.2;
/// 防守人横向截断反应延迟（秒）。
pub(super) const DEF_REACTION_LATENCY_S: f64 = 0.16;
/// 掩护人已承诺近距奔赴掩护点的 ETA 阈值（秒）。
pub(super) const COMMITTED_SCREEN_APPROACH_ETA_S: f64 = 0.65;
/// 持球人呼唤掩护时候选掩护人的最大可接受跑动 ETA（秒）。
pub(super) const MAX_CALL_SCREEN_ETA_S: f64 = 2.5;
/// 持球人与掩护人共享的防守人距离上限倍率（相对持球人一步覆盖半径 `STEP_REACH_HORIZON_S`）：
/// 统一 `on_ball` 呼叫掩护与 `off_ball` 响应掩护的物理判据，避免“持球人叫了但掩护人因防守人略沉退拒绝上提”的失配。
pub(super) const CALL_SCREEN_DEF_REACH_MULT: f64 = 1.05;
pub(super) const TACTICAL_SCREEN_DEF_REACH_MULT: f64 = 1.50;
/// 无球掩护贴髋几何相对刚体接触包络的比例系数。
pub(super) const OBS_HIP_MAJOR_RATIO: f64 = 0.62;
pub(super) const OBS_HIP_MINOR_RATIO: f64 = 0.28;
pub(super) const OBS_HIP_DEPTH_RATIO: f64 = 0.18;
pub(super) const OBS_HIP_DIAG_RATIO: f64 = 0.45;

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
    pub min_def_d: f32,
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
        // 真实防守闭合推演（含反应延迟与逆向动量制动）：
        // 若防守人当前正高速远离目标点（如扑防外扩时被反方向突破），必须先耗费物理制动时间才能折返追防，
        // 不允许 0 秒瞬时反转速度矢量。
        let def_spd =
            crate::engine::l1_physics::kinematics::defender_closeout_speed_mps(tunables, d_snap);
        let def_acc = crate::world_physics::ground_accel_mps2(
            d_snap.attributes[AttrIdx::Acceleration],
            d_snap.physical.weight_kg,
        )
        .max(4.5);
        let dt_react = horizon.min(0.22);
        let v_away = if d0 > 1.0e-4 {
            (-(ds.vel_xy[0] * dx0 + ds.vel_xy[1] * dy0) / d0).max(0.0)
        } else {
            0.0
        };
        let dt_after_react = (horizon - 0.22).max(0.0);
        let t_brake = (v_away / def_acc).min(dt_after_react);
        // 反应期匀速惯性 + 逆向制动减速期滑行（平均速度 0.5 * v_away）
        let drift_time = dt_react * 0.65 + t_brake * 0.50;
        let mom_x = ds.pos_xy[0] + ds.vel_xy[0] * drift_time;
        let mom_y = ds.pos_xy[1] + ds.vel_xy[1] * drift_time;
        let mdx = ox - mom_x;
        let mdy = oy - mom_y;
        let md = libm::hypot(mdx, mdy);
        let dt_chase = (dt_after_react - t_brake).max(0.0);
        // 刚体掩护绕行约束（与 off_ball.rs 共用 screen_detour_m）：
        // 若进攻方存在静止掩护墙阻断防守人从 [mom_x, mom_y] 直线扑向出手点 [ox, oy]，
        // 防守人必须多跑绕行增量 screen_detour，不能穿模直穿掩护人干扰投篮或突破终结。
        let off_idx = 1 - def_idx;
        let mut screen_detour = 0.0_f64;
        if dt_chase > 0.0 && md > 0.60 {
            for t_pos in 0..5 {
                let ts = &belief.actors[off_idx * 5 + t_pos];
                if !ts.active || ts.action_cue != PlayerActionState::SetScreen as u8 {
                    continue;
                }
                if libm::hypot(ts.pos_xy[0] - ox, ts.pos_xy[1] - oy) < 0.45 {
                    continue;
                }
                let detour = screen_detour_m([mom_x, mom_y], [ox, oy], ts.pos_xy, 0.95);
                if detour > screen_detour {
                    screen_detour = detour;
                }
            }
        }
        let close_step = (def_spd * dt_chase - screen_detour)
            .max(0.0)
            .min((md - 0.42).max(0.0));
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
        } else if d_pred < 0.42 && d_pred > 1.0e-6 {
            let scale = 0.42 / d_pred;
            (pdx * scale, pdy * scale, 0.42)
        } else if d_pred <= 1.0e-6 && d0 > 1.0e-6 {
            let scale = 0.42_f64.min(d0) / d0;
            (dx0 * scale, dy0 * scale, d0 * scale)
        } else {
            (pdx, pdy, d_pred)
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
    let ft_pct = crate::resolve::compute_free_throw_make_prob(
        shooter_snap.attributes[AttrIdx::FreeThrow],
        fatigue_penalty,
    );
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
        min_def_d: min_def_d as f32,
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

/// 身体坐标系下的物理可达速度盘采样（15 点，0-alloc、严格 180° 主客对称）：
/// 给定当前状态 `(my_xy, my_vel)`、最大速度 `max_spd`、最大加速度 `max_acc` 与控制时域 `tau_s`，
/// 返回 15 个满足 L1 动力学约束 `|v' - v| <= max_acc * tau_s` 且 `|v'| <= max_spd` 的 `(x_next, v_next)`：
/// - `[0]`：物理可停/最大制动候选（`|v| <= dv_max` 时为 `v'=0`，否则沿 `-v` 最大制动）
/// - `[1]`：惯性延续（保持当前速度 `v'=v`）
/// - `[2..12]`：围绕参考轴（当前速度方向或 `attack_dir`）的 10 个对称加速度边界方向（前向扇区 22.5° 精细分辨率，半径 `dv_max`）
/// - `[12..15]`：沿参考轴 `0, +0.55, -0.55` rad 的半幅加速度（半径 `0.45 * dv_max`），支持精细低速微调
#[inline]
pub(in crate::engine::l3_cognition) fn sample_reachable_velocity_disk(
    my_xy: [f64; 2],
    my_vel: [f64; 2],
    max_spd: f64,
    max_acc: f64,
    tau_s: f64,
    nav_bounds: PlayableBounds,
    attack_dir: f64,
) -> [([f64; 2], [f64; 2]); 15] {
    let vmax = max_spd.max(1.0);
    let amax = max_acc.max(2.0);
    let tau = tau_s.clamp(0.15, 1.20);
    let dv_max = amax * tau;

    let v_norm = libm::hypot(my_vel[0], my_vel[1]);
    let (ref_x, ref_y) = if v_norm > 0.25 {
        (my_vel[0] / v_norm, my_vel[1] / v_norm)
    } else {
        (attack_dir, 0.0)
    };

    let make_state = |raw_vx: f64, raw_vy: f64| -> ([f64; 2], [f64; 2]) {
        let spd = libm::hypot(raw_vx, raw_vy);
        let (vx, vy) = if spd > vmax {
            let s = vmax / spd;
            (raw_vx * s, raw_vy * s)
        } else {
            (raw_vx, raw_vy)
        };
        let (nx, ny) = nav_bounds.clamp(
            my_xy[0] + 0.5 * (my_vel[0] + vx) * tau,
            my_xy[1] + 0.5 * (my_vel[1] + vy) * tau,
        );
        ([nx, ny], [vx, vy])
    };

    // [0] 物理可停 / 最大制动
    let stop_state = if v_norm <= dv_max {
        make_state(0.0, 0.0)
    } else {
        let rem = (v_norm - dv_max) / v_norm;
        make_state(my_vel[0] * rem, my_vel[1] * rem)
    };
    // [1] 惯性延续
    let inertia_state = make_state(my_vel[0], my_vel[1]);

    let mut out = [stop_state; 15];
    out[0] = stop_state;
    out[1] = inertia_state;

    // [2..12] 10 个对称加速度边界方向（前向扇区含 ±22.5° 精细转向，满足 R(pi)R(theta) = R(theta)R(pi)）
    const RING_ANGLES: [f64; 10] = [
        0.0,
        core::f64::consts::FRAC_PI_8,
        -core::f64::consts::FRAC_PI_8,
        core::f64::consts::FRAC_PI_4,
        -core::f64::consts::FRAC_PI_4,
        core::f64::consts::FRAC_PI_2,
        -core::f64::consts::FRAC_PI_2,
        3.0 * core::f64::consts::FRAC_PI_4,
        -3.0 * core::f64::consts::FRAC_PI_4,
        core::f64::consts::PI,
    ];
    for (i, &theta) in RING_ANGLES.iter().enumerate() {
        let c = libm::cos(theta);
        let s = libm::sin(theta);
        let ax = ref_x * c - ref_y * s;
        let ay = ref_x * s + ref_y * c;
        out[2 + i] = make_state(my_vel[0] + ax * dv_max, my_vel[1] + ay * dv_max);
    }

    // [12..15] 3 个半幅精细加速方向（支持沿弧线柔和 Drift / Lift）
    const FINE_ANGLES: [f64; 3] = [0.0, 0.55, -0.55];
    for (i, &theta) in FINE_ANGLES.iter().enumerate() {
        let c = libm::cos(theta);
        let s = libm::sin(theta);
        let ax = ref_x * c - ref_y * s;
        let ay = ref_x * s + ref_y * c;
        out[12 + i] = make_state(
            my_vel[0] + ax * dv_max * 0.45,
            my_vel[1] + ay * dv_max * 0.45,
        );
    }

    out
}

/// 刚体掩护绕行附加路径长度（米，0-alloc、严格 180° 对称）：
/// 当防守人 `def_xy` 直线扑向目标 `target_xy` 的线段被静止掩护人 `screener_xy`（刚体有效半径 `body_r`）截断时，
/// 返回防守人绕开掩护墙所需的几何绕行增量（`>= 0.0`），让 Curl / Flare 空位从刚体几何自然涌现。
#[inline]
pub(in crate::engine::l3_cognition) fn screen_detour_m(
    def_xy: [f64; 2],
    target_xy: [f64; 2],
    screener_xy: [f64; 2],
    body_r: f64,
) -> f64 {
    let dx = target_xy[0] - def_xy[0];
    let dy = target_xy[1] - def_xy[1];
    let seg_len = libm::hypot(dx, dy);
    if seg_len < 0.25 {
        return 0.0;
    }
    let ux = dx / seg_len;
    let uy = dy / seg_len;
    let sx = screener_xy[0] - def_xy[0];
    let sy = screener_xy[1] - def_xy[1];
    let proj = sx * ux + sy * uy;
    if proj <= 0.15 || proj >= seg_len - 0.15 {
        return 0.0;
    }
    let perp = libm::fabs(sx * uy - sy * ux);
    if perp >= body_r {
        return 0.0;
    }
    let d1 = libm::hypot(proj, body_r);
    let d2 = libm::hypot(seg_len - proj, body_r);
    let arc_extra = (d1 + d2 - seg_len).max(0.0);
    arc_extra + (body_r - perp) * 0.85
}


/// 5v5 共享零和状态视图（0-alloc、Copy、严格 180° 主客对称）：
/// 仅包含 `WorldBelief` 与公开球探属性可见的信息，供进攻端（突分/传球前瞻）与防守端（协防/夹击/沉退/扑防/联防）
/// 在同一把 EPV 标尺 $V_{\text{off}}(s)$ 上对同一局势进行零和求值。
#[derive(Debug, Clone, Copy)]
pub(super) struct TacticalStateView {
    pub off_xy: [[f64; 2]; 5],
    pub off_vel: [[f64; 2]; 5],
    pub off_active: [bool; 5],
    pub off_bracing_screen: [bool; 5],
    pub def_xy: [[f64; 2]; 5],
    pub def_vel: [[f64; 2]; 5],
    pub def_active: [bool; 5],
    pub has_handler: bool,
    pub handler_pos: usize,
    pub handler_gathered: bool,
    pub handler_driving: bool,
    pub rim_xy: (f64, f64),
    pub attack_dir: f64,
    pub sc_ds: u16,
}

/// 5v5 进攻期望得分分解（单位：分，0-alloc、Copy）。
#[derive(Debug, Clone, Copy)]
pub(super) struct OffensiveStateEval {
    /// 平滑最优进攻状态价值 $V_{\text{off}}(s)$（LogSumExp 聚合，连续无阶跃，单位：分）。
    pub v_total: f64,
    /// 持球人当前直接投篮 EPV。
    #[allow(dead_code)]
    pub v_ball_shoot: f64,
    /// 持球人当前直接突破攻筐 EPV。
    #[allow(dead_code)]
    pub v_ball_drive: f64,
    /// 传给各无球队友后的最优单次传球期望得分（含传球失误/压迫脱手/飞行中防守补防）。
    pub v_pass_best: f64,
    /// 传给每位进攻球员（0..5）的独立 EPV（持球人槽位为 0.0）。
    #[allow(dead_code)]
    pub v_pass_per_slot: [f64; 5],
}

/// 从 `WorldBelief` 构建 0-alloc 5v5 战术状态视图（绝不读取任何上帝视角内部字段）。
#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) fn build_tactical_state_view(
    belief: &WorldBelief,
    off_idx: usize,
    def_idx: usize,
    has_handler: bool,
    handler_pos: usize,
    rim_xy: (f64, f64),
    attack_dir: f64,
    sc_ds: u16,
) -> TacticalStateView {
    let mut off_xy = [[0.0_f64; 2]; 5];
    let mut off_vel = [[0.0_f64; 2]; 5];
    let mut off_active = [false; 5];
    let mut off_bracing_screen = [false; 5];
    let mut def_xy = [[0.0_f64; 2]; 5];
    let mut def_vel = [[0.0_f64; 2]; 5];
    let mut def_active = [false; 5];
    for p in 0..5 {
        let oa = &belief.actors[off_idx * 5 + p];
        off_xy[p] = oa.pos_xy;
        off_vel[p] = oa.vel_xy;
        off_active[p] = oa.active;
        off_bracing_screen[p] = oa.action_cue == PlayerActionState::SetScreen as u8;
        let da = &belief.actors[def_idx * 5 + p];
        def_xy[p] = da.pos_xy;
        def_vel[p] = da.vel_xy;
        def_active[p] = da.active;
    }
    let h_pos = handler_pos.min(4);
    let handler_gathered = belief.actors[off_idx * 5 + h_pos].dribble_gathered;
    let handler_driving = belief.actors[off_idx * 5 + h_pos].action_cue == PlayerActionState::Drive as u8;
    TacticalStateView {
        off_xy,
        off_vel,
        off_active,
        off_bracing_screen,
        def_xy,
        def_vel,
        def_active,
        has_handler,
        handler_pos: h_pos,
        handler_gathered,
        handler_driving,
        rim_xy,
        attack_dir,
        sc_ds,
    }
}

/// 快速连续定点投篮 EPV 评估器（0-alloc、严格 180° 主客对称）：
/// 综合射程、球员投射/终结/造犯规属性、全部 5 名防守人的主防与协防干扰（二线夹击呈边际递减，三线几乎无额外收益）
/// 以及前场篮板期望，输出同一货币下的期望得分（分）。
#[inline]
pub(super) fn eval_spot_shot_epv_fast(
    geom: &CourtGeometry,
    shooter: &CompiledPlayerSnapshot,
    shooter_xy: [f64; 2],
    def_xy: &[[f64; 2]; 5],
    def_active: &[bool; 5],
    def_attrs: &[f64; 5],
    rim_xy: (f64, f64),
    attack_dir: f64,
    sc_ds: u16,
    is_catch_and_shoot: bool,
    gathered_pen: f64,
) -> f64 {
    let d_rim = geom.dist_to_rim(shooter_xy[0], shooter_xy[1], attack_dir);
    if d_rim > 11.2 {
        return 0.0;
    }
    let to_rim_x = rim_xy.0 - shooter_xy[0];
    let to_rim_y = rim_xy.1 - shooter_xy[1];
    let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
    let urx = to_rim_x / to_rim_len;
    let ury = to_rim_y / to_rim_len;

    // 扫描全部 5 名防守人的有效干扰强度（主防 + 二线夹击，边际递减，绝不硬编码人数阈值）
    let mut best_c = 0.0_f64;
    let mut second_c = 0.0_f64;
    for d in 0..5 {
        if !def_active[d] {
            continue;
        }
        let dx = def_xy[d][0] - shooter_xy[0];
        let dy = def_xy[d][1] - shooter_xy[1];
        let dist = libm::hypot(dx, dy);
        // 位于投篮人与篮筐之间时干扰最充分；完全落后在身后时干扰减弱
        let along = dx * urx + dy * ury;
        let behind_extra = if along < -0.15 {
            (-0.15 - along).min(1.2) * 0.45
        } else {
            0.0
        };
        let eff_d = dist + behind_extra;
        let raw_c = ((2.45 - eff_d) / 1.90).clamp(0.0, 1.0) * (0.76 + 0.34 * def_attrs[d]);
        if raw_c > best_c {
            second_c = best_c;
            best_c = raw_c;
        } else if raw_c > second_c {
            second_c = raw_c;
        }
    }
    // 二线夹击在近筐/强投时能显著压低命中率，但边际收益递减（第三名防守人不再叠加）
    let rim_double_w = if d_rim < 3.4 { 0.46 } else { 0.28 };
    let contest = (best_c + second_c * rim_double_w).clamp(0.0, 1.32);

    let is_three = geom.is_three_pointer(shooter_xy[0], shooter_xy[1], attack_dir);
    let pts = if is_three { 3.0 } else { 2.0 };
    let skill = if is_three {
        f64::from(shooter.attributes[AttrIdx::ThreePoint]) / 99.0
    } else if d_rim <= 2.4 {
        let fin = f64::from(shooter.attributes[AttrIdx::Layup])
            .max(f64::from(shooter.attributes[AttrIdx::Dunk]))
            .max(f64::from(shooter.attributes[AttrIdx::CloseTouch]));
        fin / 99.0
    } else {
        f64::from(shooter.attributes[AttrIdx::MidRange]) / 99.0
    };

    let base_open_p = if is_three {
        // 45 能力非射手空位 ~0.22，75 常规射手 ~0.35，92 精英射手 ~0.43
        let range_decay = ((d_rim - 7.45).max(0.0) * 0.055).min(0.24);
        (0.11 + 0.35 * skill - range_decay).clamp(0.06, 0.48)
    } else if d_rim <= 2.4 {
        // 篮下空位终结：45 ~0.50，75 ~0.64，92 ~0.72
        (0.30 + 0.45 * skill).clamp(0.32, 0.78)
    } else {
        // 中距离：45 ~0.28，75 ~0.41，92 ~0.49
        let dist_t = ((d_rim - 2.4) / 4.8).clamp(0.0, 1.0);
        (0.16 + 0.36 * skill - 0.04 * dist_t).clamp(0.12, 0.56)
    };

    let pullup_pen = if is_catch_and_shoot {
        0.0
    } else if is_three {
        0.045
    } else if d_rim > 2.4 {
        0.030
    } else {
        0.0
    };
    let contest_drop = if is_three {
        0.24 * contest
    } else if d_rim <= 2.4 {
        0.34 * contest
    } else {
        0.26 * contest
    };
    let p_make = (base_open_p - pullup_pen - gathered_pen - contest_drop).clamp(0.03, 0.78);

    // 篮下与中近距离对抗造犯规期望罚球（仅在存在近身身体对抗时成立）
    let foul_ev = if d_rim <= 3.6 && best_c > 0.15 {
        let draw_foul = f64::from(shooter.attributes[AttrIdx::DrawFoul]) / 99.0;
        let ft_pct = (0.52 + 0.38 * (f64::from(shooter.attributes[AttrIdx::FreeThrow]) / 99.0))
            .clamp(0.45, 0.94);
        let p_foul = (0.04 + 0.11 * draw_foul) * best_c.min(1.0);
        p_foul * 2.0 * ft_pct * (1.0 - p_make * 0.5)
    } else {
        0.0
    };
    let oreb_ev = (1.0 - p_make)
        * f64::from(BASE_OREB_RATE)
        * f64::from(clock_reset_value(sc_ds))
        * 0.52;
    (pts * p_make + foul_ev + oreb_ev).max(0.0)
}

/// 统一突破攻筐走廊 EPV 评估器（0-alloc、严格 180° 主客对称）：
/// 供持球直接突破 `v_ball_drive` 与接球后顺下/攻击扑防 `v_catch_drive` 共享同一物理标尺：
/// 计入全部 5 名防守人的突破走廊阻挡、反应延迟滑行后的篮下收缩、篮下终结 EPV、失误风险以及被阻停后的活球重置底价。
#[allow(clippy::too_many_arguments)]
#[inline]
fn eval_drive_corridor_epv_fast(
    geom: &CourtGeometry,
    driver: &CompiledPlayerSnapshot,
    driver_xy: [f64; 2],
    def_xy: &[[f64; 2]; 5],
    def_vel: &[[f64; 2]; 5],
    def_active: &[bool; 5],
    def_attrs: &[f64; 5],
    def_speeds: &[f64; 5],
    def_reach_bonus: &[f64; 5],
    rim_xy: (f64, f64),
    attack_dir: f64,
    sc_ds: u16,
    already_driving: bool,
    reset_floor: f64,
) -> f64 {
    let d_rim = geom.dist_to_rim(driver_xy[0], driver_xy[1], attack_dir);
    if d_rim <= 1.35 || d_rim >= 11.2 || sc_ds < 15 {
        return 0.0;
    }
    let to_rim_x = rim_xy.0 - driver_xy[0];
    let to_rim_y = rim_xy.1 - driver_xy[1];
    let d_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
    let ux = to_rim_x / d_len;
    let uy = to_rim_y / d_len;
    let drive_dist = (d_len - 1.25).max(0.5);
    let h_spd = 5.2
        + 2.2
            * ((0.50 * f64::from(driver.attributes[AttrIdx::TopSpeed])
                + 0.50 * f64::from(driver.attributes[AttrIdx::BallHandle]))
                / 99.0);
    let drive_dt = (drive_dist / h_spd).clamp(0.25, 1.30);
    let finish_xy = [rim_xy.0 - ux * 1.25, rim_xy.1 - uy * 1.25];

    let handle_skill = (0.55 * f64::from(driver.attributes[AttrIdx::BallHandle])
        + 0.45 * f64::from(driver.attributes[AttrIdx::TopSpeed]))
        / 99.0;
    let mut blockers = 0.0_f64;
    let mut proj_def_xy = *def_xy;
    let coast_dt = drive_dt.min(0.22);
    let react_dt = (drive_dt - 0.22).max(0.0);
    for d in 0..5 {
        if !def_active[d] {
            continue;
        }
        let rx = def_xy[d][0] - driver_xy[0];
        let ry = def_xy[d][1] - driver_xy[1];
        let proj = rx * ux + ry * uy;
        let perp = libm::fabs(rx * uy - ry * ux);
        let eff_w = 1.05 + def_reach_bonus[d];
        // 第一步过人物理缓冲（Blow-by Kinematics，严格 C0 连续、带横向走廊门控）：
        // 仅对真正处于突破走廊内的近身防守人（lat_gate > 0）生效，绝不误伤远处平齐的弱侧协防人；
        // 且前后沿均采用光滑斜坡过渡，彻底消除 proj = -0.35 处的阶跃断层。
        let lat_gate = ((eff_w + 0.65 - perp) / (eff_w + 0.65)).clamp(0.0, 1.0);
        let v_adv = (h_spd - def_speeds[d] * 0.92).max(0.0);
        let safe_cushion = (1.18 + v_adv * 0.20).clamp(1.10, 1.90);
        let runway_scale = ((drive_dist - 2.0) / 5.0).clamp(0.25, 1.0);
        let trail_ramp = ((proj + 0.55) / 0.55).clamp(0.0, 1.0);
        let front_ramp = ((safe_cushion - proj) / safe_cushion.max(0.45)).clamp(0.0, 1.0);
        let blowby_exposure = lat_gate * trail_ramp * front_ramp * runway_scale;
        let containment_eff =
            (1.0 - 0.56 * blowby_exposure * (0.50 + 0.50 * handle_skill)).clamp(0.32, 1.0);
        let proj_env = ((proj + 0.35) / 0.50).clamp(0.0, 1.0)
            * ((drive_dist + 0.55 - proj) / 0.50).clamp(0.0, 1.0);
        let perp_env =
            ((eff_w + 0.65 - perp) / (eff_w * 0.35 + 0.65)).clamp(0.0, 1.0);
        blockers += proj_env * perp_env * containment_eff;
        // 贴身过近被第一步过掉后需要翻髋回追，产生真实的翻髋启动延迟
        let hip_flip_lag = 0.20 * blowby_exposure;
        let eff_react_dt = (react_dt - hip_flip_lag).max(0.0);
        let coast_x = def_xy[d][0] + def_vel[d][0] * coast_dt;
        let coast_y = def_xy[d][1] + def_vel[d][1] * coast_dt;
        let fx = finish_xy[0] - coast_x;
        let fy = finish_xy[1] - coast_y;
        let df = libm::hypot(fx, fy);
        if df > 0.25 && eff_react_dt > 0.0 {
            let collapse_frac = if df < 4.8 { 0.85 } else { 0.35 };
            let step = (def_speeds[d] * eff_react_dt * collapse_frac).min((df - 0.65).max(0.0));
            proj_def_xy[d] = [coast_x + (fx / df) * step, coast_y + (fy / df) * step];
        } else {
            proj_def_xy[d] = [coast_x, coast_y];
        }
    }

    let finish_epv = eval_spot_shot_epv_fast(
        geom,
        driver,
        finish_xy,
        &proj_def_xy,
        def_active,
        def_attrs,
        rim_xy,
        attack_dir,
        sc_ds.saturating_sub((drive_dt * 10.0) as u16),
        false,
        0.0,
    );
    let corridor_open = (1.0 - blockers * 0.34).clamp(0.10, 1.0);
    let p_tov = (0.045 + (1.0 - handle_skill) * 0.075 + blockers * 0.065).clamp(0.04, 0.48);
    let dist_fac = (1.0 - ((drive_dist - 2.2).max(0.0) / 9.0) * 0.32).clamp(0.48, 1.0);
    let drive_mom_boost = if already_driving { 0.12 } else { 0.0 };
    // 长距离持球推进对运球与速度要求更高，短距离顺下/近筐一步启动则主要看通道是否开阔
    let long_drive_w = ((drive_dist - 2.2) / 4.5).clamp(0.0, 1.0);
    let skill_fac = (1.0 - 0.55 * long_drive_w) + (0.55 * long_drive_w) * handle_skill;
    let p_reach = ((0.30 + 0.65 * corridor_open + drive_mom_boost) * skill_fac * dist_fac)
        .clamp(0.05, 0.96);
    // 突破受阻但未失误的 (1 - p_reach) 分支保持活球重置价值 reset_floor（不错误折算为 0 分）
    ((1.0 - p_tov) * (p_reach * finish_epv + (1.0 - p_reach) * reset_floor)).max(0.0)
}

/// 统一货币下的动作体能机会成本（单位：分 `pts`，0-alloc、确定性、严格 180° 主客对称）。
///
/// 物理根基：
/// - `L1 kinematics` 中 `fatigue` 直接线性衰减极速（`-18%`）、横移（`-22%`）与投篮命中；
/// - `fatigue = chronic(cumulative_stamina) + 0.40 * acute(cumulative_stamina - burst_energy)`；
/// - 因此高强度动作（贴身逼抢、全速扑防、挤过掩护）的边际体能消耗会转化为本段出场后续回合的期望净胜分折损，
///   且当球员已疲劳或爆发力偏低时边际代价呈凸性上升；在读秒/紧迫阶段（`clock_urgency -> 1`）因剩余回合少而自然衰减。
#[inline]
pub(super) fn eval_action_energy_cost_pts(
    fatigue: f64,
    burst_energy: f64,
    move_dist_m: f64,
    intensity: f64,
    clock_urgency: f32,
) -> f32 {
    let fat = fatigue.clamp(0.0, 1.0);
    let low_burst = ((65.0 - burst_energy.clamp(0.0, 100.0)) / 65.0).clamp(0.0, 1.0);
    let marginal_mult = 1.0 + 1.45 * fat + 0.90 * low_burst;
    let effort_units =
        (move_dist_m.max(0.0) / 6.0).clamp(0.0, 1.25) * 0.45 + intensity.clamp(0.0, 1.0) * 0.55;
    let urgency_discount = (1.0 - 0.65 * f64::from(clock_urgency.clamp(0.0, 1.0))).clamp(0.25, 1.0);
    (0.048 * effort_units * marginal_mult * urgency_discount) as f32
}

/// 5v5 统一零和状态价值函数 $V_{\text{off}}(s)$（0-alloc、确定性、严格 180° 主客对称）：
/// 联合评估持球人当前所有真实物理动作分支：
/// 1. 持球直接投篮 `v_ball_shoot`；
/// 2. 持球直接突破攻筐 `v_ball_drive`（若未停球，计入全部 5 名防守人的突破走廊阻挡与护筐干扰，沉退护筐大个子天然压低此项）；
/// 3. 传球给任意活跃无球队友 `v_pass_per_slot[j]`（复用 `physics::pass` L2/L3 单一真源压迫失误/脱手率 + 传球线路拦截 + 飞行期间全部 5 名防守人的运动学扑防收敛 + 接球后投篮/突破威胁）；
/// 当 `!state.has_handler`（传球飞行或争抢活球期）时，绝不构造幽灵持球人，直接对全部 5 名进攻人的即时接球/空位威胁求 Smooth-Max；
/// 最后以温度 `tau = 0.14` 的 Smooth-Max (LogSumExp) 聚合为连续可微、无阶跃的进攻期望得分 $V_{\text{off}}(s)$。
pub(super) fn eval_offensive_state_epv(
    geom: &CourtGeometry,
    state: &TacticalStateView,
    off_lineup: &[u8; 5],
    off_players: &[CompiledPlayerSnapshot],
    def_lineup: &[u8; 5],
    def_players: &[CompiledPlayerSnapshot],
) -> OffensiveStateEval {
    let mut off_snaps: [Option<&CompiledPlayerSnapshot>; 5] = [None; 5];
    let mut def_attrs = [0.65_f64; 5];
    let mut def_speeds = [6.4_f64; 5];
    let mut def_reach_bonus = [0.0_f64; 5];

    for p in 0..5 {
        let or = off_lineup[p];
        if or != ROSTER_IDX_NONE && usize::from(or) < off_players.len() {
            off_snaps[p] = Some(&off_players[usize::from(or)]);
        }
        let dr = def_lineup[p];
        if dr != ROSTER_IDX_NONE && usize::from(dr) < def_players.len() {
            let ds = &def_players[usize::from(dr)];
            def_attrs[p] = (0.55 * f64::from(ds.attributes[AttrIdx::PerimeterDefense])
                + 0.45 * f64::from(ds.attributes[AttrIdx::Strength]))
                / 99.0;
            def_speeds[p] = 5.4
                + 2.3
                    * ((0.60 * f64::from(ds.attributes[AttrIdx::TopSpeed])
                        + 0.40 * f64::from(ds.attributes[AttrIdx::LateralAgility]))
                        / 99.0);
            def_reach_bonus[p] = crate::physics::pass::defender_reach_bonus_m(
                ds.physical.reach_radius_m(),
                ds.physical.shoulder_half_width_m(),
            );
        }
    }

    const TAU: f64 = 0.14;
    let reset_floor = f64::from(clock_reset_value(state.sc_ds)) * 0.42;

    // 传球飞行或无明确持球人时：绝不构造幽灵持球人，直接聚合全部 5 名活跃进攻球员的潜在接球投篮/冲筐威胁
    if !state.has_handler {
        let mut v_slots = [0.0_f64; 5];
        let mut v_best = 0.0_f64;
        let mut m = reset_floor;
        for j in 0..5 {
            if !state.off_active[j] {
                continue;
            }
            let Some(j_snap) = off_snaps[j] else {
                continue;
            };
            let v_s = eval_spot_shot_epv_fast(
                geom,
                j_snap,
                state.off_xy[j],
                &state.def_xy,
                &state.def_active,
                &def_attrs,
                state.rim_xy,
                state.attack_dir,
                state.sc_ds,
                true,
                0.0,
            );
            let v_d = if !state.off_bracing_screen[j] {
                eval_drive_corridor_epv_fast(
                    geom,
                    j_snap,
                    state.off_xy[j],
                    &state.def_xy,
                    &state.def_vel,
                    &state.def_active,
                    &def_attrs,
                    &def_speeds,
                    &def_reach_bonus,
                    state.rim_xy,
                    state.attack_dir,
                    state.sc_ds,
                    false,
                    reset_floor,
                )
            } else {
                0.0
            };
            let vj = v_s.max(v_d);
            v_slots[j] = vj;
            if vj > v_best {
                v_best = vj;
            }
            if vj > m {
                m = vj;
            }
        }
        let mut sum_exp = libm::exp((reset_floor - m) / TAU);
        for j in 0..5 {
            if state.off_active[j] && v_slots[j] > 0.0 {
                sum_exp += libm::exp((v_slots[j] - m) / TAU);
            }
        }
        let v_total = m + TAU * libm::log(sum_exp.max(1.0));
        return OffensiveStateEval {
            v_total,
            v_ball_shoot: 0.0,
            v_ball_drive: 0.0,
            v_pass_best: v_best,
            v_pass_per_slot: v_slots,
        };
    }

    let h = state.handler_pos.min(4);
    let Some(h_snap) = off_snaps[h] else {
        return OffensiveStateEval {
            v_total: 0.0,
            v_ball_shoot: 0.0,
            v_ball_drive: 0.0,
            v_pass_best: 0.0,
            v_pass_per_slot: [0.0; 5],
        };
    };
    let h_xy = state.off_xy[h];
    let h_dist_rim = geom.dist_to_rim(h_xy[0], h_xy[1], state.attack_dir);

    // 1. 持球直接投篮 EPV
    let gathered_pen = if state.handler_gathered && h_dist_rim > 2.8 {
        0.04
    } else {
        0.0
    };
    let v_ball_shoot = eval_spot_shot_epv_fast(
        geom,
        h_snap,
        h_xy,
        &state.def_xy,
        &state.def_active,
        &def_attrs,
        state.rim_xy,
        state.attack_dir,
        state.sc_ds,
        false,
        gathered_pen,
    );

    // 2. 持球直接突破攻筐 EPV（共享统一走廊评估器，未停球时有效；沉退护筐大个子天然压低此项）
    let v_ball_drive = if !state.handler_gathered {
        eval_drive_corridor_epv_fast(
            geom,
            h_snap,
            h_xy,
            &state.def_xy,
            &state.def_vel,
            &state.def_active,
            &def_attrs,
            &def_speeds,
            &def_reach_bonus,
            state.rim_xy,
            state.attack_dir,
            state.sc_ds,
            state.handler_driving,
            reset_floor,
        )
    } else {
        0.0
    };

    // 3. 传球给任意活跃无球队友 EPV（纯 L2/L3 SSOT 压迫模型 + 线路拦截 + 飞行中运动学扑防收敛）
    let mut nearest_onball_def_m = f64::INFINITY;
    let mut close_def_count = 0u8;
    for d in 0..5 {
        if !state.def_active[d] {
            continue;
        }
        let d_h = libm::hypot(state.def_xy[d][0] - h_xy[0], state.def_xy[d][1] - h_xy[1]);
        if d_h < nearest_onball_def_m {
            nearest_onball_def_m = d_h;
        }
        if d_h < crate::physics::pass::close_defender_radius_m(def_reach_bonus[d]) {
            close_def_count = close_def_count.saturating_add(1);
        }
    }
    let passer_acc = h_snap.attributes[AttrIdx::PassAccuracy];
    let passer_vis = h_snap.attributes[AttrIdx::PassVision];

    let mut v_pass_per_slot = [0.0_f64; 5];
    let mut v_pass_best = 0.0_f64;
    for j in 0..5 {
        if j == h || !state.off_active[j] {
            continue;
        }
        let Some(j_snap) = off_snaps[j] else {
            continue;
        };
        let j_xy = state.off_xy[j];
        let j_dist_rim = geom.dist_to_rim(j_xy[0], j_xy[1], state.attack_dir);
        if j_dist_rim > 11.5 {
            continue;
        }
        let px = j_xy[0] - h_xy[0];
        let py = j_xy[1] - h_xy[1];
        let d_pass = libm::hypot(px, py);
        if d_pass < 0.6 {
            continue;
        }
        let pux = px / d_pass;
        let puy = py / d_pass;
        let dt_flight = (d_pass / 15.5).clamp(0.14, 0.85);
        let coast_dt = dt_flight.min(0.16);
        let closeout_dt = (dt_flight - 0.16).max(0.0);

        // 传球线路拦截风险（全部 5 名防守人均可在传球走廊内伸手截断）
        // + 飞行期间单主扑防者运动学收敛（真实篮球只有最快 1 名防守人扑向接球点，其余 4 人留守各自对位，
        //   绝不假设全员 5 人同时瞬移扑防而低估丢掉对位人的真实代价）
        let mut p_lane_steal = 0.0_f64;
        let mut catch_def_xy = state.def_xy;
        let mut best_closeout_d: Option<usize> = None;
        let mut best_closeout_eta = f64::INFINITY;
        for d in 0..5 {
            if !state.def_active[d] {
                continue;
            }
            let rx = state.def_xy[d][0] - h_xy[0];
            let ry = state.def_xy[d][1] - h_xy[1];
            let proj = rx * pux + ry * puy;
            let perp = libm::fabs(rx * puy - ry * pux);
            if proj > 1.10 && proj < d_pass - 0.30 {
                let lane_r = 1.05 + def_reach_bonus[d];
                if perp < lane_r {
                    let s_d = ((lane_r - perp) / lane_r) * 0.44;
                    p_lane_steal = 1.0 - (1.0 - p_lane_steal) * (1.0 - s_d);
                }
            }
            let coast_x = state.def_xy[d][0] + state.def_vel[d][0] * coast_dt;
            let coast_y = state.def_xy[d][1] + state.def_vel[d][1] * coast_dt;
            catch_def_xy[d] = [coast_x, coast_y];
            let dc = libm::hypot(j_xy[0] - coast_x, j_xy[1] - coast_y);
            let eta_d = (dc - 0.65).max(0.0) / def_speeds[d].max(4.5);
            if eta_d + 1.0e-9 < best_closeout_eta {
                best_closeout_eta = eta_d;
                best_closeout_d = Some(d);
            }
        }
        if let Some(d) = best_closeout_d {
            if closeout_dt > 0.0 {
                let coast_x = catch_def_xy[d][0];
                let coast_y = catch_def_xy[d][1];
                let cx = j_xy[0] - coast_x;
                let cy = j_xy[1] - coast_y;
                let dc = libm::hypot(cx, cy);
                if dc > 0.35 {
                    let step = (def_speeds[d] * closeout_dt).min((dc - 0.65).max(0.0));
                    catch_def_xy[d] = [coast_x + (cx / dc) * step, coast_y + (cy / dc) * step];
                }
            }
        }

        let j_hands = j_snap.attributes[AttrIdx::HandsCatch];
        let (_, press_loss) = crate::physics::pass::passer_pressure_bobble_prob_and_loss(
            passer_acc,
            passer_vis,
            j_hands,
            nearest_onball_def_m,
            close_def_count,
        );
        let j_spd = libm::hypot(state.off_vel[j][0], state.off_vel[j][1]);
        let long_loss = crate::physics::pass::long_pass_catch_loss_extra(
            d_pass,
            passer_acc,
            j_hands,
            j_spd,
            false,
        );
        let screen_loss =
            crate::physics::pass::screen_bracing_catch_loss(state.off_bracing_screen[j]);
        let p_tov_j = (p_lane_steal + press_loss + long_loss + screen_loss).clamp(0.0, 0.78);

        let sc_after = state.sc_ds.saturating_sub((dt_flight * 10.0) as u16);
        let v_catch_shoot = eval_spot_shot_epv_fast(
            geom,
            j_snap,
            j_xy,
            &catch_def_xy,
            &state.def_active,
            &def_attrs,
            state.rim_xy,
            state.attack_dir,
            sc_after,
            true,
            0.0,
        );
        // 接球后顺下/攻击扑防与持球突破共享完全一致的走廊 EPV 评估器（同标尺、计入护筐与失误）
        let v_catch_drive = if !state.off_bracing_screen[j] && j_dist_rim > 1.4 && j_dist_rim < 8.5
        {
            eval_drive_corridor_epv_fast(
                geom,
                j_snap,
                j_xy,
                &catch_def_xy,
                &state.def_vel,
                &state.def_active,
                &def_attrs,
                &def_speeds,
                &def_reach_bonus,
                state.rim_xy,
                state.attack_dir,
                sc_after,
                false,
                reset_floor,
            )
        } else {
            0.0
        };
        let v_after_catch = v_catch_shoot.max(v_catch_drive);
        let v_pass_j = ((1.0 - p_tov_j) * v_after_catch - p_tov_j * 0.22).max(0.0);
        v_pass_per_slot[j] = v_pass_j;
        if v_pass_j > v_pass_best {
            v_pass_best = v_pass_j;
        }
    }

    // 4. Smooth-Max (LogSumExp, tau = 0.14) 聚合全部真实进攻分支
    let mut m = v_ball_shoot.max(v_ball_drive).max(reset_floor);
    for &vp in &v_pass_per_slot {
        if vp > m {
            m = vp;
        }
    }
    let mut sum_exp = libm::exp((v_ball_shoot - m) / TAU)
        + libm::exp((v_ball_drive - m) / TAU)
        + libm::exp((reset_floor - m) / TAU);
    for j in 0..5 {
        if j != h && state.off_active[j] && v_pass_per_slot[j] > 0.0 {
            sum_exp += libm::exp((v_pass_per_slot[j] - m) / TAU);
        }
    }
    let v_total = m + TAU * libm::log(sum_exp.max(1.0));

    OffensiveStateEval {
        v_total,
        v_ball_shoot,
        v_ball_drive,
        v_pass_best,
        v_pass_per_slot,
    }
}

#[cfg(test)]
mod pass_lane_tests {
    use super::*;

    #[test]
    fn unread_public_metric_cannot_trigger_a_rule_through_negation() {
        let context = [None, Some(100.0), None, None, None, None];
        let unknown = PredicateExpr::Not(Box::new(PredicateExpr::Cmp {
            subject: 4,
            metric_key: crate::tactical_ir::OffensiveContextMetric::DefenseIsZone as u16,
            op: 2,
            val: 0.0,
        }));
        let enough_time = PredicateExpr::Cmp {
            subject: 4,
            metric_key: 55,
            op: 2,
            val: 90.0,
        };
        assert_eq!(eval_predicate(&unknown, &context), None);
        assert_eq!(
            eval_predicate(
                &PredicateExpr::All(vec![enough_time.clone(), unknown.clone()]),
                &context
            ),
            None
        );
        assert_eq!(
            eval_predicate(&PredicateExpr::Any(vec![unknown, enough_time]), &context),
            Some(true)
        );
    }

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

    #[test]
    fn reachable_velocity_disk_and_screen_detour_are_exact_180_symmetric() {
        let bounds = PlayableBounds {
            min_x: -13.5,
            max_x: 13.5,
            min_y: -7.2,
            max_y: 7.2,
        };
        let a =
            sample_reachable_velocity_disk([3.2, -1.8], [2.4, 1.1], 7.5, 8.2, 0.65, bounds, 1.0);
        let b =
            sample_reachable_velocity_disk([-3.2, 1.8], [-2.4, -1.1], 7.5, 8.2, 0.65, bounds, -1.0);
        for i in 0..15 {
            assert!((a[i].0[0] + b[i].0[0]).abs() < 1e-12, "x mismatch at {i}");
            assert!((a[i].0[1] + b[i].0[1]).abs() < 1e-12, "y mismatch at {i}");
            assert!((a[i].1[0] + b[i].1[0]).abs() < 1e-12, "vx mismatch at {i}");
            assert!((a[i].1[1] + b[i].1[1]).abs() < 1e-12, "vy mismatch at {i}");
        }
        let d_a = screen_detour_m([2.0, 1.0], [6.0, 1.0], [4.0, 1.2], 0.95);
        let d_b = screen_detour_m([-2.0, -1.0], [-6.0, -1.0], [-4.0, -1.2], 0.95);
        assert!(
            d_a > 0.5,
            "screen blocking direct path must yield positive detour: {d_a}"
        );
        assert!(
            (d_a - d_b).abs() < 1e-12,
            "screen_detour_m must be exact 180-deg symmetric"
        );
    }

    fn make_test_player(three_pt: u8, layup: u8, perim_def: u8, handle: u8) -> CompiledPlayerSnapshot {
        let mut attributes = hoops_spec::PlayerAttributes38::default();
        attributes[AttrIdx::ThreePoint] = three_pt;
        attributes[AttrIdx::MidRange] = three_pt.saturating_sub(5);
        attributes[AttrIdx::Layup] = layup;
        attributes[AttrIdx::Dunk] = layup;
        attributes[AttrIdx::CloseTouch] = layup;
        attributes[AttrIdx::BallHandle] = handle;
        attributes[AttrIdx::PassAccuracy] = 80;
        attributes[AttrIdx::PassVision] = 80;
        attributes[AttrIdx::HandsCatch] = 82;
        attributes[AttrIdx::TopSpeed] = 80;
        attributes[AttrIdx::LateralAgility] = 80;
        attributes[AttrIdx::PerimeterDefense] = perim_def;
        attributes[AttrIdx::Strength] = perim_def;
        attributes[AttrIdx::DrawFoul] = 75;
        attributes[AttrIdx::FreeThrow] = 80;
        CompiledPlayerSnapshot {
            player_id: String::new(),
            display_name: String::new(),
            jersey_number_code: 0,
            physical: hoops_spec::PhysicalProfile {
                height_cm: 198.0,
                wingspan_cm: 206.0,
                standing_reach_cm: 261.0,
                weight_kg: 96.0,
                age: 26,
                dominant_hand: 0,
                display_position: 2,
            },
            attributes,
            tendencies: hoops_spec::PlayerTendencies {
                zone_weights: [0.25, 0.15, 0.15, 0.15, 0.30],
                drive_vs_pullup: 0.5,
                pass_vs_shoot: 0.5,
                pnr_roll_vs_pop: 0.5,
                crash_orb: 0.25,
                gamble_steal: 0.25,
            },
            functional: hoops_spec::PlayerFunctionalProfile {
                scores: [70.0; 9],
                guard_tiers: [true; 5],
            },
            badge_indices: Vec::new(),
        }
    }

    #[test]
    fn zero_sum_epv_is_exact_180_degree_symmetric() {
        let geom = CourtGeometry::from_rules(&hoops_spec::RuleSet::nba_default().court);
        let off_players = vec![
            make_test_player(88, 84, 75, 88),
            make_test_player(92, 72, 70, 75),
            make_test_player(85, 78, 75, 74),
            make_test_player(50, 86, 80, 62),
            make_test_player(45, 92, 85, 55),
        ];
        let def_players = vec![
            make_test_player(75, 75, 84, 75),
            make_test_player(75, 75, 80, 75),
            make_test_player(75, 75, 82, 75),
            make_test_player(75, 75, 84, 75),
            make_test_player(75, 75, 88, 75),
        ];
        let lineup = [0u8, 1, 2, 3, 4];

        let state_home = TacticalStateView {
            off_xy: [[5.8, 0.4], [12.4, 6.8], [7.5, -5.2], [11.0, -3.0], [10.8, 1.5]],
            off_vel: [[1.2, -0.4], [0.0, 0.0], [0.5, 0.2], [0.0, 0.0], [1.8, -0.3]],
            off_active: [true; 5],
            off_bracing_screen: [false; 5],
            def_xy: [[7.2, 0.2], [12.1, 5.4], [8.8, -4.1], [11.4, -1.9], [11.6, 0.5]],
            def_vel: [[0.5, 0.1], [0.0, 0.0], [0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
            def_active: [true; 5],
            has_handler: true,
            handler_pos: 0,
            handler_gathered: false,
            handler_driving: false,
            rim_xy: geom.rim_xy(1.0),
            attack_dir: 1.0,
            sc_ds: 160,
        };
        let mut state_away = state_home;
        for i in 0..5 {
            state_away.off_xy[i] = [-state_home.off_xy[i][0], -state_home.off_xy[i][1]];
            state_away.off_vel[i] = [-state_home.off_vel[i][0], -state_home.off_vel[i][1]];
            state_away.def_xy[i] = [-state_home.def_xy[i][0], -state_home.def_xy[i][1]];
            state_away.def_vel[i] = [-state_home.def_vel[i][0], -state_home.def_vel[i][1]];
        }
        state_away.rim_xy = geom.rim_xy(-1.0);
        state_away.attack_dir = -1.0;

        let ev_h = eval_offensive_state_epv(&geom, &state_home, &lineup, &off_players, &lineup, &def_players);
        let ev_a = eval_offensive_state_epv(&geom, &state_away, &lineup, &off_players, &lineup, &def_players);
        assert!(
            (ev_h.v_total - ev_a.v_total).abs() < 1e-12,
            "v_total must be exact 180-deg symmetric: {} vs {}",
            ev_h.v_total,
            ev_a.v_total
        );
        assert!((ev_h.v_ball_shoot - ev_a.v_ball_shoot).abs() < 1e-12);
        assert!((ev_h.v_ball_drive - ev_a.v_ball_drive).abs() < 1e-12);
        assert!((ev_h.v_pass_best - ev_a.v_pass_best).abs() < 1e-12);
    }

    #[test]
    fn zero_sum_epv_emerges_drop_closeout_double_team_and_anti_swarm() {
        let geom = CourtGeometry::from_rules(&hoops_spec::RuleSet::nba_default().court);
        let rim_x = geom.rim_xy(1.0).0;
        let lineup = [0u8, 1, 2, 3, 4];
        let def_players = vec![make_test_player(75, 75, 84, 75); 5];

        // 场景 A（沉退涌现，0人贴防持球人也不必上扑）：
        // 持球人是非射手（ThreePoint=42, Layup=86）在三分线外，队友4是顺下大个子；
        // 即使当前 0 名防守人贴身持球人，中锋（def 4）守沉退篮下比扑出三分线更显著压低 V_off！
        let off_non_shooter = vec![
            make_test_player(42, 86, 75, 85),
            make_test_player(82, 72, 70, 72),
            make_test_player(82, 72, 70, 72),
            make_test_player(78, 76, 75, 70),
            make_test_player(40, 92, 85, 55),
        ];
        let mut s_drop = TacticalStateView {
            off_xy: [
                [rim_x - 7.8, 0.0],
                [rim_x - 1.2, 6.9],
                [rim_x - 1.2, -6.9],
                [rim_x - 6.8, 5.0],
                [rim_x - 2.4, 0.5],
            ],
            off_vel: [[0.0; 2]; 5],
            off_active: [true; 5],
            off_bracing_screen: [false; 5],
            // 0 名防守人贴防持球人（主防被掩护挂在身后）
            def_xy: [
                [rim_x - 9.4, 1.5],
                [rim_x - 1.8, 6.2],
                [rim_x - 1.8, -6.2],
                [rim_x - 6.2, 4.4],
                [rim_x - 1.7, 0.1], // 中锋守沉退保护篮下与顺下
            ],
            def_vel: [[0.0; 2]; 5],
            def_active: [true; 5],
            has_handler: true,
            handler_pos: 0,
            handler_gathered: false,
            handler_driving: false,
            rim_xy: (rim_x, 0.0),
            attack_dir: 1.0,
            sc_ds: 160,
        };
        let mut s_rush = s_drop;
        s_rush.def_xy[4] = [rim_x - 6.9, 0.0]; // 中锋弃筐扑出三分线防非射手
        let ev_drop = eval_offensive_state_epv(&geom, &s_drop, &lineup, &off_non_shooter, &lineup, &def_players);
        let ev_rush = eval_offensive_state_epv(&geom, &s_rush, &lineup, &off_non_shooter, &lineup, &def_players);
        assert!(
            ev_drop.v_total < ev_rush.v_total,
            "Drop coverage vs non-shooter+roller must beat rushing out even with 0 defenders on ball: drop={:.3} vs rush={:.3}",
            ev_drop.v_total,
            ev_rush.v_total
        );

        // 场景 B（外线精英射手无人防 -> 扑防自然涌现）：
        // 把持球人换成 94 精英三分射手，且顺下无近筐空位时，扑防持球人显著降低 V_off！
        let mut off_sniper_handler = off_non_shooter.clone();
        off_sniper_handler[0] = make_test_player(94, 78, 70, 86);
        s_drop.off_xy[4] = [rim_x - 6.5, -4.8]; // 队友4不在篮下
        s_rush.off_xy[4] = [rim_x - 6.5, -4.8];
        let ev_leave_sniper = eval_offensive_state_epv(&geom, &s_drop, &lineup, &off_sniper_handler, &lineup, &def_players);
        let ev_close_sniper = eval_offensive_state_epv(&geom, &s_rush, &lineup, &off_sniper_handler, &lineup, &def_players);
        assert!(
            ev_close_sniper.v_total < ev_leave_sniper.v_total - 0.12,
            "Closing out on unguarded elite 3PT handler must sharply lower V_off: close={:.3} vs leave={:.3}",
            ev_close_sniper.v_total,
            ev_leave_sniper.v_total
        );

        // 场景 C（智能夹击 vs 禁止弃防底角射手）：
        // 持球人在篮下背打（Layup=95），已有 1 名主防贴身；
        // 情况 C1：防守人3对位的是 40 非射手 -> 放空去夹击篮下，V_off 下降（智能夹击涌现）！
        // 情况 C2：防守人3对位的是 95 底角射手 -> 放空去夹击篮下，V_off 上升（拒绝放空射手）！
        let make_post_state = |def3_doubles: bool| TacticalStateView {
            off_xy: [
                [rim_x - 1.7, 0.3], // 篮下强攻持球人
                [rim_x - 1.0, 6.9],
                [rim_x - 7.5, 4.2],
                [rim_x - 1.1, -6.9], // 底角队友3
                [rim_x - 7.5, -4.2],
            ],
            off_vel: [[0.0; 2]; 5],
            off_active: [true; 5],
            off_bracing_screen: [false; 5],
            def_xy: [
                [rim_x - 1.1, 0.1], // 已有主防贴身
                [rim_x - 1.5, 6.2],
                [rim_x - 6.8, 3.8],
                if def3_doubles {
                    [rim_x - 1.9, -0.5] // 夹击篮下
                } else {
                    [rim_x - 1.5, -6.1] // 守住底角队友3
                },
                [rim_x - 6.8, -3.8],
            ],
            def_vel: [[0.0; 2]; 5],
            def_active: [true; 5],
            has_handler: true,
            handler_pos: 0,
            handler_gathered: true,
            handler_driving: false,
            rim_xy: (rim_x, 0.0),
            attack_dir: 1.0,
            sc_ds: 140,
        };
        let mut off_c1 = vec![make_test_player(82, 76, 75, 75); 5];
        off_c1[0] = make_test_player(50, 95, 80, 72);
        off_c1[3] = make_test_player(38, 65, 75, 55); // 底角非射手
        let ev_c1_stay = eval_offensive_state_epv(&geom, &make_post_state(false), &lineup, &off_c1, &lineup, &def_players);
        let ev_c1_dbl = eval_offensive_state_epv(&geom, &make_post_state(true), &lineup, &off_c1, &lineup, &def_players);
        assert!(
            ev_c1_dbl.v_total < ev_c1_stay.v_total,
            "Doubling dominant paint scorer off a 38-3PT non-shooter must lower V_off: dbl={:.3} vs stay={:.3}",
            ev_c1_dbl.v_total,
            ev_c1_stay.v_total
        );

        let mut off_c2 = off_c1.clone();
        off_c2[3] = make_test_player(95, 72, 70, 75); // 底角精英射手
        let ev_c2_stay = eval_offensive_state_epv(&geom, &make_post_state(false), &lineup, &off_c2, &lineup, &def_players);
        let ev_c2_dbl = eval_offensive_state_epv(&geom, &make_post_state(true), &lineup, &off_c2, &lineup, &def_players);
        assert!(
            ev_c2_stay.v_total < ev_c2_dbl.v_total,
            "Leaving a 95-3PT corner sniper to double must increase V_off: stay={:.3} vs dbl={:.3}",
            ev_c2_stay.v_total,
            ev_c2_dbl.v_total
        );

        // 场景 D（反三人扎堆）：已有 2 人夹击持球人时，第 3 人再放空射手扑向持球人必导致 V_off 恶化！
        let s_two_def = make_post_state(true);
        let mut s_three_def = s_two_def;
        s_three_def.def_xy[1] = [rim_x - 2.2, 0.9]; // 第 3 人弃防队友1去三夹持球人
        let ev_2def = eval_offensive_state_epv(&geom, &s_two_def, &lineup, &off_c1, &lineup, &def_players);
        let ev_3def = eval_offensive_state_epv(&geom, &s_three_def, &lineup, &off_c1, &lineup, &def_players);
        assert!(
            ev_2def.v_total < ev_3def.v_total,
            "Third defender swarming an already double-teamed handler must worsen V_off: 2def={:.3} vs 3def={:.3}",
            ev_2def.v_total,
            ev_3def.v_total
        );
    }

}

/// 第一性原理 1v1 攻防错位优势评估（严格 180° 对称，零球星名/槽位硬编码）：
/// 纯粹由进攻方控运/速度/持球投/投射/体型力量与主防人横移/外防/内防/体型力量差驱动，
/// 返回 `[-1.0, 1.0]`，正值表示持球人具备显著 1v1 单打错位优势。
#[inline]
pub(super) fn eval_iso_matchup_advantage(
    off_snap: &CompiledPlayerSnapshot,
    def_snap: &CompiledPlayerSnapshot,
) -> f32 {
    let off_handle = f32::from(off_snap.attributes[AttrIdx::BallHandle]) / 99.0;
    let off_speed = f32::from(off_snap.attributes[AttrIdx::TopSpeed]) / 99.0;
    let off_pullup = f32::from(off_snap.attributes[AttrIdx::OffDribbleShot]) / 99.0;
    let off_shot = f32::from(
        off_snap.attributes[AttrIdx::ThreePoint].max(off_snap.attributes[AttrIdx::MidRange]),
    ) / 99.0;
    let off_create = 0.30 * off_handle + 0.25 * off_speed + 0.25 * off_pullup + 0.20 * off_shot;
    let off_size = 0.55 * (f32::from(off_snap.attributes[AttrIdx::Strength]) / 99.0)
        + 0.45 * ((off_snap.physical.height_cm as f32 - 180.0) / 35.0).clamp(0.0, 1.0);

    let def_lat = f32::from(def_snap.attributes[AttrIdx::LateralAgility]) / 99.0;
    let def_perim = f32::from(def_snap.attributes[AttrIdx::PerimeterDefense]) / 99.0;
    let def_int = f32::from(def_snap.attributes[AttrIdx::InteriorDefense]) / 99.0;
    let def_str = f32::from(def_snap.attributes[AttrIdx::Strength]) / 99.0;
    let def_contain = 0.36 * def_lat + 0.36 * def_perim + 0.14 * def_int + 0.14 * def_str;
    let def_size = 0.55 * def_str
        + 0.45 * ((def_snap.physical.height_cm as f32 - 180.0) / 35.0).clamp(0.0, 1.0);

    let skill_diff = off_create - def_contain;
    let size_mismatch = (off_size - def_size).max(0.0);
    let elite_creator = (off_create - 0.74).max(0.0);
    (skill_diff * 1.75 + size_mismatch * 0.55 + elite_creator * 1.15).clamp(-1.0, 1.0)
}
