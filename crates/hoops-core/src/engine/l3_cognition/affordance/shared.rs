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
    pub approaching_screener: bool,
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
}
