//! 第一性原理物理几何判定模块（0-alloc、严格 180° 主客对称）。
//!
//! 将战术链路各环节的“通顺 / 阻塞”与协同空间包络统一还原为真实物理量：
//! 1. 刚体身体半径（`shoulder_half_width_m` / `screen_half_width_m`）
//! 2. 绕行时间优势 $\Delta t_{\text{sep}}$（追防人绕过掩护胶囊体时间 - 持球人推进时间）
//! 3. 传球拦截时间余量 $\Delta t_{\text{pass}}$（防守人到达传球线时间 - 球飞行时间）
//! 4. 协防拦截时间对比（防守人赶到突破/顺下拦截点时间 vs 进攻人到达篮筐时间）

use super::affordance::screen_detour_m;
use super::harness::{BeliefSlot, IntentKind, PublicCue};
use crate::engine::PlayerActionState;

/// 战术链路环节的物理阻塞归因（0-alloc、`Copy`，供 Phase 2 `PlayChainState` 与遥测复用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum BlockReason {
    #[default]
    None = 0,
    /// 防守沉退护筐，封堵直线攻筐通道
    Dropped = 1,
    /// 防守换防，抵消借掩护加速优势
    Switched = 2,
    /// 防守夹击持球人，封锁持球推进
    Blitzed = 3,
    /// 防守截断传球路线（$\Delta t_{\text{pass}} \le 0$）
    Denied = 4,
    /// 弱侧协防卡住顺下路线
    Tagged = 5,
    /// 物理窗口耗尽仍未建立优势
    Stalled = 6,
}

/// 掩护环节的物理几何评估结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenGeometryEval {
    /// 掩护人当前几何位置是否满足合法立定架墙条件
    pub can_plant: bool,
    /// 追防人绕行时间减去持球人推进时间（秒，> 0 表示掩护产生正时间优势）
    pub time_advantage_s: f64,
    /// 持球人一步启动覆盖半径（米，由持球人真实速度推导）
    pub handler_step_reach_m: f64,
    /// 物理阻塞归因（无阻塞时为 `BlockReason::None`）
    pub block_reason: BlockReason,
}

/// L1 物理层默认人体刚体半宽（米，与 `l1_physics::physics` 默认胶囊半径 `0.30m` 保持单一真理源）。
pub const DEFAULT_BODY_HALF_WIDTH_M: f64 = 0.30;

/// 单拍仿真时间步长（秒，10 Hz = 0.1s/tick，单一真理源）。
pub const SIM_TICK_DT_S: f64 = 0.1;

/// 球员一步反应与启动覆盖时间窗口（秒，用于推导一步启动半径 `v_max * ONE_STEP_REACTION_S`）。
pub const ONE_STEP_REACTION_S: f64 = 0.45;

/// 两具球员身体不穿透的最小物理中心距（米）：严格等于双方肩半宽之和。
#[inline]
pub fn rigid_clearance_m(half_w_a: f64, half_w_b: f64) -> f64 {
    (half_w_a + half_w_b).max(0.45)
}

/// 持球人擦肩借掩护的切线偏置（米）：
/// 等于双方身体半径和加上半个持球人肩宽（运球外侧护球余量）。
/// 因为 $0.5 \cdot r_h < 2 \cdot r_{\text{def}}$，追防人几何上无法从持球人与掩护人缝隙中穿过。
#[inline]
pub fn shoulder_rub_offset_m(handler_half_w: f64, screener_half_w: f64) -> f64 {
    handler_half_w + screener_half_w + 0.5 * handler_half_w
}

/// 两名球员能够直接贴身手递手（DHO）交接的物理距离上限（米）：
/// 严格等于双方半臂展之和（单臂水平伸展即可零飞行交接，随真实臂展自适应）。
#[inline]
pub fn handoff_reach_m(wingspan_a_cm: f64, wingspan_b_cm: f64) -> f64 {
    0.5 * (wingspan_a_cm + wingspan_b_cm) / 100.0
}

/// 判定持球人与接球人当前是否处于真实物理贴身手递手（DHO）交接窗口（严格 180° 对称）：
/// - 必须基于两人当前真实距离（而非远端提前量落点），位于 `[0.30m, handoff_reach_m]` 贴身臂展包络内；
/// - 仅当双方处于当前战术 DHO 配对或刚借掩护擦肩绕切时才触发贴身手递手球路。
#[inline]
pub fn is_dho_handoff_geometry(
    passer_xy: [f64; 2],
    receiver_xy: [f64; 2],
    wingspan_a_cm: f64,
    wingspan_b_cm: f64,
    is_tactical_dho_pair: bool,
    used_screen_recently: bool,
    receiver_bracing_screen: bool,
) -> bool {
    if receiver_bracing_screen {
        return false;
    }
    let d_now = libm::hypot(receiver_xy[0] - passer_xy[0], receiver_xy[1] - passer_xy[1]);
    let reach = handoff_reach_m(wingspan_a_cm, wingspan_b_cm);
    if is_tactical_dho_pair {
        (0.30..=reach).contains(&d_now)
    } else {
        used_screen_recently && (1.15..=reach).contains(&d_now)
    }
}

/// 手递手贴身交接目标点（1 拍内递至接球人胸前怀中，避免大提前量抛传，严格 180° 反对称）。
#[inline]
pub fn handoff_transfer_target_xy(receiver_xy: [f64; 2], receiver_vel_xy: [f64; 2]) -> [f64; 2] {
    [
        receiver_xy[0] + receiver_vel_xy[0] * 0.08,
        receiver_xy[1] + receiver_vel_xy[1] * 0.08,
    ]
}

/// 顺下卡位/截断传球的物理站位偏置（米）：等于双方接触包络的 2 倍，保证身体卡在顺下人与篮筐之间。
#[inline]
pub fn roller_seal_offset_m(defender_half_w: f64, roller_half_w: f64) -> f64 {
    2.0 * rigid_clearance_m(defender_half_w, roller_half_w)
}

/// 统一判定两名进攻队友当前是否处于同一协同原语配对中。
/// 协同配对时只保留刚体最小包络 `rigid_clearance_m`，豁免外围空间拉开软斥力。
#[inline]
pub fn is_coop_spacing_partner(
    intent_kind: IntentKind,
    intent_target_slot: u8,
    my_slot: usize,
    is_ball_handler: bool,
    teammate_slot: usize,
    tb: &BeliefSlot,
) -> bool {
    let is_screen_beneficiary =
        intent_kind == IntentKind::SetScreen && teammate_slot == usize::from(intent_target_slot);
    let is_handler_rubbing_ball_screen = is_ball_handler
        && intent_kind == IntentKind::Drive
        && (tb.action_cue == PlayerActionState::SetScreen as u8
            || (tb.signal_cue == PublicCue::BallScreen as u8
                && tb.signal_target_slot == my_slot as u8));
    let is_cutter_using_screen = intent_kind == IntentKind::Cut
        && (tb.action_cue == PlayerActionState::SetScreen as u8
            || (tb.signal_cue == PublicCue::OffBallScreen as u8
                && tb.signal_target_slot == my_slot as u8));
    let is_offball_screen_target = tb.signal_cue == PublicCue::OffBallScreen as u8
        && tb.signal_target_slot == my_slot as u8;
    let is_handoff_curl =
        intent_kind == IntentKind::Cut && teammate_slot == usize::from(intent_target_slot);

    is_screen_beneficiary
        || is_handler_rubbing_ball_screen
        || is_cutter_using_screen
        || is_offball_screen_target
        || is_handoff_curl
}

/// 由真实距离与真实移动速度计算运动学到达 tick 数（1 tick = 0.1s）。
#[inline]
pub fn kinematic_eta_ticks(dist_m: f64, speed_mps: f64, min_ticks: u8, max_ticks: u8) -> u8 {
    let v = speed_mps.max(1.5);
    let ticks = libm::ceil((dist_m.max(0.0) / v) * 10.0);
    let lo = f64::from(min_ticks);
    let hi = f64::from(max_ticks.max(min_ticks));
    ticks.clamp(lo, hi) as u8
}

/// 评估掩护人在当前位置的物理几何有效性（严格 180° 主客对称）。
///
/// - `handler_xy`: 被掩护人（持球人或无球切入人）位置
/// - `handler_v_max`: 被掩护人最大速度（m/s）
/// - `def_xy_opt`: 追防人位置（视野外不可见时为 `None`）
/// - `def_v_max`: 追防人最大速度（m/s）
/// - `screener_xy`: 掩护人位置
/// - `contact_span`: 掩护人与追防人的刚体接触跨度（`scr_half_w + chase_half_w`）
/// - `rim_xy`: 进攻篮筐坐标
/// - `already_holding`: 是否已处于立定掩护保持态（用于自然物理滞回）
pub fn eval_screen_geometry(
    handler_xy: [f64; 2],
    handler_v_max: f64,
    def_xy_opt: Option<[f64; 2]>,
    def_v_max: f64,
    screener_xy: [f64; 2],
    contact_span: f64,
    rim_xy: (f64, f64),
    already_holding: bool,
) -> ScreenGeometryEval {
    let vh = handler_v_max.max(2.0);
    let vd = def_v_max.max(2.0);
    // 持球人一步启动覆盖半径：0.45s 反应与第一步加速覆盖距离（随球员真实速度自适应）
    let handler_step_reach_m = vh * ONE_STEP_REACTION_S;
    let scr_to_handler = libm::hypot(handler_xy[0] - screener_xy[0], handler_xy[1] - screener_xy[1]);
    let t_h_to_scr = scr_to_handler / vh;

    let Some(def_xy) = def_xy_opt else {
        // 追防人暂时位于掩护人背后视野外：只要掩护人已在持球人一步启动范围内即可合法立定并转向篮筐侧观察
        return ScreenGeometryEval {
            can_plant: scr_to_handler <= handler_step_reach_m,
            time_advantage_s: 0.0,
            handler_step_reach_m,
            block_reason: BlockReason::None,
        };
    };

    let scr_to_def = libm::hypot(def_xy[0] - screener_xy[0], def_xy[1] - screener_xy[1]);
    let detour_to_handler =
        screen_detour_m(def_xy, handler_xy, screener_xy, contact_span + 0.25);

    // 构造持球人借掩护向篮筐方向推进一个接触跨度后的探测点，评估绕行时间差 Δt_sep
    let to_rim_x = rim_xy.0 - screener_xy[0];
    let to_rim_y = rim_xy.1 - screener_xy[1];
    let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.25);
    let probe_xy = [
        screener_xy[0] + (to_rim_x / to_rim_len) * (contact_span * 1.5),
        screener_xy[1] + (to_rim_y / to_rim_len) * (contact_span * 1.5),
    ];
    let d_h_probe = libm::hypot(probe_xy[0] - handler_xy[0], probe_xy[1] - handler_xy[1]);
    let d_d_probe = libm::hypot(probe_xy[0] - def_xy[0], probe_xy[1] - def_xy[1]);
    let detour_to_probe = screen_detour_m(def_xy, probe_xy, screener_xy, contact_span);
    let time_advantage_s = (d_d_probe + detour_to_probe) / vd - (d_h_probe / vh);

    let t_def_to_scr = scr_to_def / vd;
    let reach_mult = if already_holding { 2.55 } else { 2.35 };
    // 物理可落位条件：
    // 1) 已切入追防线段产生绕行增量；
    // 2) 已贴近追防人接触包络；
    // 3) 已在持球人一步启动覆盖半径内，且防守人可在持球人抵达+半秒启动窗口内被引入墙面（含沉退防守）
    let can_plant = detour_to_handler > 0.0
        || scr_to_def <= contact_span * reach_mult
        || (scr_to_handler <= handler_step_reach_m && t_def_to_scr <= t_h_to_scr + 0.55);

    let def_rim_dist = libm::hypot(rim_xy.0 - def_xy[0], rim_xy.1 - def_xy[1]);
    let scr_rim_dist = to_rim_len;
    let block_reason = if !can_plant || time_advantage_s > 0.0 {
        BlockReason::None
    } else if def_rim_dist + contact_span < scr_rim_dist {
        BlockReason::Dropped
    } else {
        BlockReason::Switched
    };

    ScreenGeometryEval {
        can_plant,
        time_advantage_s,
        handler_step_reach_m,
        block_reason,
    }
}

/// 判定持球人是否已从物理几何上借掩护越过掩护平面（无硬编码距离魔数）。
///
/// 以掩护人位置为原点、指向篮筐的单位向量 $\hat{u}_{\text{rim}}$ 为法向：
/// 当持球人沿篮筐方向已越过掩护中心半个接触跨度且速度朝向篮筐时，返回 `true`。
#[inline]
pub fn handler_cleared_screen_plane(
    handler_xy: [f64; 2],
    handler_vel: [f64; 2],
    screener_xy: [f64; 2],
    rim_xy: (f64, f64),
    contact_span: f64,
    handler_v_max: f64,
) -> bool {
    let rx = rim_xy.0 - screener_xy[0];
    let ry = rim_xy.1 - screener_xy[1];
    let r_len = libm::hypot(rx, ry).max(0.25);
    let ux = rx / r_len;
    let uy = ry / r_len;

    let rel_x = handler_xy[0] - screener_xy[0];
    let rel_y = handler_xy[1] - screener_xy[1];
    let proj_toward_rim = rel_x * ux + rel_y * uy;
    let vel_toward_rim = handler_vel[0] * ux + handler_vel[1] * uy;
    let dist_to_scr = libm::hypot(rel_x, rel_y);
    let step_reach = handler_v_max.max(2.0) * ONE_STEP_REACTION_S;

    (proj_toward_rim > contact_span * 0.5 && vel_toward_rim > 0.0)
        || (proj_toward_rim > 0.0 && dist_to_scr > step_reach)
}

/// 判定防守人在物理时间上是否有能力在持球人突破到篮筐前赶到拦截走廊。
///
/// 若弱侧远端防守人到达突破走廊中段所需时间大于持球人直杀篮筐的时间，则物理上无协防可能，
/// 无需被持球人突破事件高频惊醒。
#[inline]
pub fn can_intercept_drive_before_rim(
    def_xy: [f64; 2],
    def_v_max: f64,
    handler_xy: [f64; 2],
    handler_v_max: f64,
    rim_xy: (f64, f64),
) -> bool {
    let vh = handler_v_max.max(2.0);
    let vd = def_v_max.max(2.0);
    let d_h_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
    let t_drive = d_h_rim / vh;
    // 突破走廊中段拦截点（持球人与篮筐连线中点）
    let mid_x = 0.5 * (handler_xy[0] + rim_xy.0);
    let mid_y = 0.5 * (handler_xy[1] + rim_xy.1);
    let d_def_mid = libm::hypot(mid_x - def_xy[0], mid_y - def_xy[1]);
    let t_help = d_def_mid / vd;
    t_help <= t_drive
}

/// 传球拦截时间余量 $\Delta t_{\text{pass}}$（秒）：
/// 返回“防守人截断传球线段的最短时间 - 球飞到截断投影点的时间”。
/// `> 0.0` 表示传球路线通顺；`<= 0.0` 表示传球被该防守人物理封堵（`BlockReason::Denied`）。
#[inline]
pub fn pass_lane_time_margin_s(
    passer_xy: [f64; 2],
    target_xy: [f64; 2],
    pass_speed_mps: f64,
    def_xy: [f64; 2],
    def_v_max: f64,
    intercept_radius_m: f64,
) -> f64 {
    let dx = target_xy[0] - passer_xy[0];
    let dy = target_xy[1] - passer_xy[1];
    let seg_len = libm::hypot(dx, dy);
    if seg_len < 0.25 {
        return 1.0;
    }
    let ux = dx / seg_len;
    let uy = dy / seg_len;
    let proj = ((def_xy[0] - passer_xy[0]) * ux + (def_xy[1] - passer_xy[1]) * uy)
        .clamp(0.0, seg_len);
    let closest_x = passer_xy[0] + ux * proj;
    let closest_y = passer_xy[1] + uy * proj;
    let perp_dist = libm::hypot(def_xy[0] - closest_x, def_xy[1] - closest_y);
    let t_ball = proj / pass_speed_mps.max(4.0);
    let t_def = (perp_dist - intercept_radius_m).max(0.0) / def_v_max.max(2.0);
    t_def - t_ball
}

/// 判定顺下人当前是否在物理攻筐时间窗内威胁篮筐（且弱侧协防人能及时赶到卡位）。
#[inline]
pub fn roller_threatens_rim(
    roller_xy: [f64; 2],
    roller_v_max: f64,
    rim_xy: (f64, f64),
    helper_xy: [f64; 2],
    helper_v_max: f64,
    tag_offset_m: f64,
) -> bool {
    let vr = roller_v_max.max(2.0);
    let vh = helper_v_max.max(2.0);
    let r_dist_rim = libm::hypot(rim_xy.0 - roller_xy[0], rim_xy.1 - roller_xy[1]);
    let t_roll = r_dist_rim / vr;
    // 顺下人在 1.0 秒运动学攻筐窗口内构成直接护筐威胁
    if t_roll > 1.0 {
        return false;
    }
    let r_len = r_dist_rim.max(0.25);
    let tag_x = roller_xy[0] + ((rim_xy.0 - roller_xy[0]) / r_len) * tag_offset_m;
    let tag_y = roller_xy[1] + ((rim_xy.1 - roller_xy[1]) / r_len) * tag_offset_m;
    let t_help = libm::hypot(tag_x - helper_xy[0], tag_y - helper_xy[1]) / vh;
    t_help <= t_roll + 0.35
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dho_handoff_geometry_and_transfer_target_are_strictly_180_symmetric() {
        let p_h = [5.4, 2.6];
        let r_close_h = [6.3, 2.2]; // ~0.98m < 1.15m shoulder-to-shoulder handoff!
        let r_far_h = [8.6, 2.2];   // ~3.22m > reach, must NOT be handoff
        let r_vel_h = [2.5, -1.8];
        let w_a = 216.0;
        let w_b = 198.0;

        assert!(is_dho_handoff_geometry(p_h, r_close_h, w_a, w_b, true, false, false));
        assert!(is_dho_handoff_geometry(
            [-p_h[0], -p_h[1]],
            [-r_close_h[0], -r_close_h[1]],
            w_a,
            w_b,
            true,
            false,
            false
        ));
        assert!(!is_dho_handoff_geometry(p_h, r_far_h, w_a, w_b, true, false, false));
        assert!(!is_dho_handoff_geometry(
            [-p_h[0], -p_h[1]],
            [-r_far_h[0], -r_far_h[1]],
            w_a,
            w_b,
            true,
            false,
            false
        ));
        // Non-DHO pair without recent screen must not be classified as handoff
        assert!(!is_dho_handoff_geometry(p_h, r_close_h, w_a, w_b, false, false, false));
        // Bracing screener must NEVER be treated as a DHO handoff receiver
        assert!(!is_dho_handoff_geometry(p_h, r_close_h, w_a, w_b, true, true, true));

        let t_h = handoff_transfer_target_xy(r_close_h, r_vel_h);
        let t_a = handoff_transfer_target_xy([-r_close_h[0], -r_close_h[1]], [-r_vel_h[0], -r_vel_h[1]]);
        assert!((t_h[0] + t_a[0]).abs() < 1e-12 && (t_h[1] + t_a[1]).abs() < 1e-12);
    }

    #[test]
    fn screen_geometry_and_pass_lane_are_strictly_180_symmetric() {
        let rim_home = (12.75_f64, 0.0_f64);
        let rim_away = (-12.75_f64, 0.0_f64);
        let h_xy = [5.5, 2.0];
        let d_xy = [7.2, 1.8];
        let s_xy = [6.8, 1.2];
        let e_home = eval_screen_geometry(h_xy, 6.2, Some(d_xy), 5.8, s_xy, 0.60, rim_home, false);
        let e_away = eval_screen_geometry(
            [-h_xy[0], -h_xy[1]],
            6.2,
            Some([-d_xy[0], -d_xy[1]]),
            5.8,
            [-s_xy[0], -s_xy[1]],
            0.60,
            rim_away,
            false,
        );
        assert_eq!(e_home.can_plant, e_away.can_plant);
        assert_eq!(e_home.block_reason, e_away.block_reason);
        assert!((e_home.time_advantage_s - e_away.time_advantage_s).abs() < 1e-12);
        assert!((e_home.handler_step_reach_m - e_away.handler_step_reach_m).abs() < 1e-12);

        let m_home = pass_lane_time_margin_s([5.0, 2.0], [10.0, -3.0], 14.0, [7.5, -0.5], 6.0, 0.65);
        let m_away =
            pass_lane_time_margin_s([-5.0, -2.0], [-10.0, 3.0], 14.0, [-7.5, 0.5], 6.0, 0.65);
        assert!((m_home - m_away).abs() < 1e-12);
        assert!(m_home <= 0.0, "defender standing directly on pass line must deny lane");

        let open_margin =
            pass_lane_time_margin_s([5.0, 2.0], [10.0, -3.0], 14.0, [5.0, -4.0], 6.0, 0.65);
        assert!(open_margin > 0.0, "distant defender must leave pass lane open");
    }

    #[test]
    fn handler_cleared_screen_plane_detects_drive_past_wall() {
        let rim = (12.75, 0.0);
        let scr = [7.0, 1.0];
        // 持球人尚在掩护外侧，未过掩护平面
        assert!(!handler_cleared_screen_plane(
            [6.2, 1.2],
            [2.0, 0.0],
            scr,
            rim,
            0.60,
            6.0,
        ));
        // 持球人已越过掩护中心向篮筐推进
        assert!(handler_cleared_screen_plane(
            [7.6, 0.9],
            [3.2, -0.4],
            scr,
            rim,
            0.60,
            6.0,
        ));
        // 持球人背离篮筐大幅后撤（距掩护人超过 step_reach 但 proj_toward_rim < 0），不得误判为越过掩护平面
        assert!(!handler_cleared_screen_plane(
            [3.0, 1.0],
            [-2.5, 0.0],
            scr,
            rim,
            0.60,
            6.0,
        ));
    }

    #[test]
    fn can_intercept_drive_before_rim_filters_distant_weakside_defender() {
        let rim = (12.75, 0.0);
        let handler = [7.5, 2.5];
        // 弱侧远端底角防守人离突破走廊过远，物理上无法在持球人攻筐前赶到拦截点
        assert!(!can_intercept_drive_before_rim(
            [11.5, -7.0],
            5.8,
            handler,
            6.5,
            rim,
        ));
        // 强侧罚球线附近协防人可及时赶到突破走廊中段
        assert!(can_intercept_drive_before_rim(
            [9.5, 0.5],
            6.0,
            handler,
            6.5,
            rim,
        ));
    }

    #[test]
    fn eval_screen_geometry_returns_none_block_reason_when_screener_cannot_plant_and_is_symmetric() {
        let rim_h = (12.75, 0.0);
        let rim_a = (-12.75, 0.0);
        // 掩护人远在 6m 外根本未落位，即使防守人贴身或沉退也不得误判为 Switched/Dropped
        let eval_h = eval_screen_geometry(
            [5.5, 1.0],
            6.2,
            Some([6.6, 0.8]),
            5.8,
            [9.5, -4.5],
            0.62,
            rim_h,
            false,
        );
        let eval_a = eval_screen_geometry(
            [-5.5, -1.0],
            6.2,
            Some([-6.6, -0.8]),
            5.8,
            [-9.5, 4.5],
            0.62,
            rim_a,
            false,
        );
        assert!(!eval_h.can_plant);
        assert_eq!(eval_h.block_reason, BlockReason::None);
        assert_eq!(eval_a.can_plant, eval_h.can_plant);
        assert_eq!(eval_a.block_reason, BlockReason::None);
        assert!((eval_h.time_advantage_s - eval_a.time_advantage_s).abs() < 1e-9);
    }
}
