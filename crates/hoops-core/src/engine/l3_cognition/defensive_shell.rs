//! L3 去中心化动态防守壳层（Decentralized Dynamic Defensive Shell）。
//!
//! 严格遵守 Emergence v2.3 边界与 0-alloc 确定性原则：
//! - 每名防守球员仅基于自身 `WorldBelief`、`CourtGeometry`、己方 `matchups` 与己方 `CoachIntent`
//!   独立推导出当前防守壳层角色（`OnBall` / `StrongSideDeny` / `NailHelper` / `LowMan` / `WeakSidePerimeter`）。
//! - 绝不读取任何队友或对手的私有 `ActiveIntent`，绝不依赖中央调度状态机。
//! - 全程纯栈标量与 `libm` 数学，100% Home/Away 180° 几何对称，动态适配 NBA/FIBA 场地尺寸。

use crate::engine::l3_cognition::harness::WorldBelief;
use crate::engine::l4_coach::coach_intent::DefensiveRole;
use crate::physics::CourtGeometry;

/// 去中心化防守壳层角色（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ShellRole {
    /// 主防持球人
    OnBall = 0,
    /// 强侧（球侧）一传位紧逼/拒传防守人：保持强侧纪律，不被打穿绝不盲目收缩篮下
    StrongSideDeny = 1,
    /// 弱侧高位/罚球线钉子位（Nail）协防人：仅在持球人实际突破外线平面朝钉子位/油漆区攻击时触发假协防回撤
    NailHelper = 2,
    /// 弱侧最深护框协防人（Low Man）：在突破深入（`handler_dist_rim < 6.8m driving (or < 8.0m driving with primary beaten / < 5.0m static)`）或顺下切入时承担首要 `HelpRim` / 顶顺下职责
    LowMan = 3,
    /// 弱侧非 LowMan 外线防守人：稳守射手，仅在 LowMan 已收缩护框（X-Out 轮转）或传球飞向己方防区无人看守队友时执行 `RotateCloseout`
    WeakSidePerimeter = 4,
}

impl ShellRole {
    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::OnBall),
            1 => Some(Self::StrongSideDeny),
            2 => Some(Self::NailHelper),
            3 => Some(Self::LowMan),
            4 => Some(Self::WeakSidePerimeter),
            _ => None,
        }
    }
}

/// 单名防守人从自身 `WorldBelief` 推导出的壳层态势上下文（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShellAssignment {
    pub role: ShellRole,
    /// 罚球线钉子位（Nail）坐标（动态适配 NBA/FIBA 与攻防方向）
    pub nail_xy: [f64; 2],
    /// 弱侧 LowMan 是否已收缩护框（距篮筐 < 3.65m 且脱离原对位 > 2.0m），用于驱动弱侧外线 X-Out 轮转
    pub low_man_collapsed: bool,
    /// 持球人是否正在越过外线平面向钉子位/油漆区施压突破
    pub handler_penetrating_perimeter: bool,
    /// 持球人是否已实质过掉主防人（主防人落后于篮筐侧或失位 > 1.75m）
    pub handler_beat_primary: bool,
    /// 是否达到 LowMan 护框/顶顺下触发条件（突破深入 < 6.8m / 突破过掉主防人且 < 8.0m / 静态深入 < 5.0m / 可见顺下者）
    pub rim_help_triggered: bool,
    /// 若 LowMan 已收缩护框，记录其被放空的弱侧进攻人对位坐标（用于 X-Out 轮转参考）
    pub vacated_low_man_off_xy: Option<[f64; 2]>,
    /// 弱侧外线协防队友是否已就位可承担 X-Out 轮转（用于折扣 LowMan 放空射手的边际代价）
    pub weak_side_xout_ready: bool,
}

/// 判断坐标 `y` 是否位于相对于持球人 `ball_y` 的弱侧（100% Home/Away 180° 旋转对称）。
#[inline]
pub fn is_weak_side_y(ball_y: f64, target_y: f64) -> bool {
    if libm::fabs(ball_y) < 1.2 {
        return false;
    }
    let ball_side_sign = if ball_y >= 0.0 { 1.0 } else { -1.0 };
    target_y * ball_side_sign < -0.35
}

/// 判断坐标 `y` 是否位于相对于持球人 `ball_y` 的强侧（100% Home/Away 180° 旋转对称）。
#[inline]
pub fn is_strong_side_y(ball_y: f64, target_y: f64) -> bool {
    if libm::fabs(ball_y) < 1.2 {
        return false;
    }
    let ball_side_sign = if ball_y >= 0.0 { 1.0 } else { -1.0 };
    target_y * ball_side_sign >= -0.35
}

/// 去中心化动态转换错位/停球对位解析（Stop Ball → Cross-Match，0-alloc、180° 对称）：
/// 仅基于防守人自身 `WorldBelief` 与己方 `matchups`，当名义主防人明显落后于持球人或转换失位时，
/// 由球-筐之间最近的防守人临时接管持球人（Stop Ball），原名义主防人对称交叉接管其原对位人，
/// 杜绝多人追球或 4–7m 无人停球的转换高速公路。
///
/// 返回 `(effective_matchups, effective_on_ball_def_pos, is_cross_matched)`。
#[allow(clippy::too_many_arguments)]
pub fn resolve_effective_matchups(
    belief: &WorldBelief,
    geom: &CourtGeometry,
    off_idx: usize,
    def_idx: usize,
    rim_xy: (f64, f64),
    matchups: &[u8; 5],
    has_handler: bool,
    handler_slot: usize,
    handler_xy: [f64; 2],
) -> ([u8; 5], Option<usize>, bool) {
    let mut eff = *matchups;
    if !has_handler || handler_slot >= 10 || handler_slot / 5 != off_idx {
        return (eff, None, false);
    }
    let handler_pos = handler_slot % 5;
    let mut nom_def_pos: Option<usize> = None;
    for (d_pos, &m_off) in matchups.iter().enumerate() {
        if usize::from(m_off).min(4) == handler_pos {
            nom_def_pos = Some(d_pos);
            break;
        }
    }
    let Some(nom_pos) = nom_def_pos else {
        return (eff, None, false);
    };
    let nom_slot = def_idx * 5 + nom_pos;
    let handler_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);

    let (nom_compromised, nom_dist_ball) = if !belief.actors[nom_slot].active {
        (true, f64::INFINITY)
    } else {
        let nxy = belief.actors[nom_slot].pos_xy;
        let nom_dist_rim = libm::hypot(rim_xy.0 - nxy[0], rim_xy.1 - nxy[1]);
        let nom_d_ball = libm::hypot(handler_xy[0] - nxy[0], handler_xy[1] - nxy[1]);
        let trailing_beaten = nom_dist_rim > handler_dist_rim + 1.35 && nom_d_ball > 3.10;
        let transition_gap = handler_dist_rim > geom.three_arc_radius_m + 1.2
            && (nom_d_ball > 4.20 || (nom_d_ball > 3.20 && nom_dist_rim > handler_dist_rim + 0.35));
        // 轮转/协防失位：原主防人因收缩护筐等原因距接球人 > 3.5m 时，若已有队友近身完成 X-Out 扑防则平滑交叉接管
        let rotated_far = nom_d_ball > 3.50;
        (trailing_beaten || transition_gap || rotated_far, nom_d_ball)
    };

    if !nom_compromised {
        return (eff, Some(nom_pos), false);
    }

    // 在球与篮筐之间（或与球平齐）按 0.25s 运动学 ETA 寻找最快到达停球走廊的防守人（Stop Ball / X-Out 接管）
    let h_vel = belief.actors[handler_slot].vel_xy;
    let t_eta = 0.25_f64;
    let h_pred_x = handler_xy[0] + h_vel[0] * t_eta;
    let h_pred_y = handler_xy[1] + h_vel[1] * t_eta;
    let h_pred_rim = libm::hypot(rim_xy.0 - h_pred_x, rim_xy.1 - h_pred_y);
    let ideal_stop_rim = (h_pred_rim - 1.35).max(1.35);

    let mut stopper_pos: Option<usize> = None;
    let mut best_score = f64::INFINITY;
    for d_pos in 0..5 {
        if d_pos == nom_pos {
            continue;
        }
        let d_slot = def_idx * 5 + d_pos;
        if !belief.actors[d_slot].active {
            continue;
        }
        let dxy = belief.actors[d_slot].pos_xy;
        let dvel = belief.actors[d_slot].vel_xy;
        let d_rim = libm::hypot(rim_xy.0 - dxy[0], rim_xy.1 - dxy[1]);
        let d_ball = libm::hypot(handler_xy[0] - dxy[0], handler_xy[1] - dxy[1]);
        // 常规停球：处于球-筐之间且明显更近球；若是纯半场轮转接管（原主防人在内线而非落后于球后），
        // 要求接管队友已实质贴近持球人（< 3.0m 且比原主防人近至少 1.2m），避免无谓乱换对位
        let nom_behind_or_transition = !belief.actors[nom_slot].active
            || libm::hypot(
                rim_xy.0 - belief.actors[nom_slot].pos_xy[0],
                rim_xy.1 - belief.actors[nom_slot].pos_xy[1],
            ) > handler_dist_rim + 0.35
            || handler_dist_rim > geom.three_arc_radius_m + 1.2;
        let eligible = if nom_behind_or_transition {
            d_rim <= handler_dist_rim + 0.45 && d_ball + 0.55 < nom_dist_ball && d_ball < 7.5
        } else {
            d_rim <= handler_dist_rim + 0.45 && d_ball + 1.20 < nom_dist_ball && d_ball < 4.8
        };
        if eligible {
            let d_pred_x = dxy[0] + dvel[0] * t_eta;
            let d_pred_y = dxy[1] + dvel[1] * t_eta;
            let d_ball_pred = libm::hypot(h_pred_x - d_pred_x, h_pred_y - d_pred_y);
            let d_rim_pred = libm::hypot(rim_xy.0 - d_pred_x, rim_xy.1 - d_pred_y);
            let stop_score = d_ball_pred + libm::fabs(d_rim_pred - ideal_stop_rim) * 0.25;
            if stop_score + 1e-6 < best_score {
                best_score = stop_score;
                stopper_pos = Some(d_pos);
            }
        }
    }

    if let Some(sp) = stopper_pos {
        eff.swap(nom_pos, sp);
        return (eff, Some(sp), true);
    }
    (eff, Some(nom_pos), false)
}

/// 基于单名防守人自身的 `WorldBelief`、`CourtGeometry` 与己方 `matchups`，
/// 去中心化计算其 `ShellAssignment`（0-alloc、Home/Away 严格对称）。
#[allow(clippy::too_many_arguments)]
pub fn classify_defensive_shell(
    belief: &WorldBelief,
    geom: &CourtGeometry,
    slot: usize,
    off_idx: usize,
    def_idx: usize,
    rim_xy: (f64, f64),
    attack_dir: f64,
    matchups: &[u8; 5],
    def_roles: &[DefensiveRole; 5],
    off_three_attrs: &[f32; 5],
    handler_xy: [f64; 2],
    has_handler: bool,
    handler_slot: usize,
    handler_is_driving: bool,
    any_roller_visible: bool,
    _prev_role: Option<ShellRole>,
) -> ShellAssignment {
    let (eff_matchups, eff_on_ball_pos, _) = resolve_effective_matchups(
        belief,
        geom,
        off_idx,
        def_idx,
        rim_xy,
        matchups,
        has_handler,
        handler_slot,
        handler_xy,
    );
    classify_defensive_shell_resolved(
        belief,
        geom,
        slot,
        off_idx,
        def_idx,
        rim_xy,
        attack_dir,
        &eff_matchups,
        eff_on_ball_pos,
        def_roles,
        off_three_attrs,
        handler_xy,
        has_handler,
        handler_slot,
        handler_is_driving,
        any_roller_visible,
        _prev_role,
    )
}

/// 内部快速路径：接收已解析的 `(eff_matchups, eff_on_ball_pos)`，避免单名防守人单拍重复执行停球对位扫描。
#[allow(clippy::too_many_arguments)]
pub(super) fn classify_defensive_shell_resolved(
    belief: &WorldBelief,
    geom: &CourtGeometry,
    slot: usize,
    off_idx: usize,
    def_idx: usize,
    rim_xy: (f64, f64),
    attack_dir: f64,
    matchups: &[u8; 5],
    eff_on_ball_pos: Option<usize>,
    def_roles: &[DefensiveRole; 5],
    off_three_attrs: &[f32; 5],
    handler_xy: [f64; 2],
    has_handler: bool,
    handler_slot: usize,
    handler_is_driving: bool,
    any_roller_visible: bool,
    _prev_role: Option<ShellRole>,
) -> ShellAssignment {
    let pos_idx = slot % 5;
    let my_off_pos = usize::from(matchups[pos_idx]).min(4);
    let my_off_slot = off_idx * 5 + my_off_pos;

    // 罚球线中央钉子位（Nail）：距篮筐约为油漆区长度减篮筐内缩 + 0.35m，y = 0
    let nail_dist = (geom.paint_length_m - geom.rim_offset_m + 0.35).max(3.8);
    let nail_xy = [rim_xy.0 - attack_dir * nail_dist, 0.0];

    let handler_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
    let perim_plane = (geom.three_arc_radius_m + 0.35).max(7.2);
    let handler_penetrating_perimeter =
        (handler_is_driving && handler_dist_rim < perim_plane) || handler_dist_rim < 5.8;
    // 检测第一道有效主防人是否已被持球人过掉（纯基于 WorldBelief 物理位置，180° 对称）
    let mut handler_beat_primary = false;
    if has_handler && (handler_is_driving || handler_dist_rim < 5.2) && handler_dist_rim < 8.0 {
        let primary_def_slot = eff_on_ball_pos
            .map(|p| def_idx * 5 + p)
            .filter(|&s| belief.actors[s].active);
        if let Some(pd_slot) = primary_def_slot {
            let pd_xy = belief.actors[pd_slot].pos_xy;
            let pd_d_rim = libm::hypot(rim_xy.0 - pd_xy[0], rim_xy.1 - pd_xy[1]);
            let pd_gap = libm::hypot(pd_xy[0] - handler_xy[0], pd_xy[1] - handler_xy[1]);
            if pd_d_rim > handler_dist_rim - 0.15 || pd_gap > 1.75 {
                handler_beat_primary = true;
            }
        }
    }
    let rim_help_triggered = (handler_dist_rim < 8.0 && handler_is_driving && handler_beat_primary)
        || (handler_dist_rim < 6.4 && handler_is_driving)
        || (handler_dist_rim < 4.2 && handler_beat_primary)
        || handler_dist_rim < 3.0
        || any_roller_visible;

    if has_handler && handler_slot == my_off_slot {
        return ShellAssignment {
            role: ShellRole::OnBall,
            nail_xy,
            low_man_collapsed: false,
            handler_penetrating_perimeter,
            handler_beat_primary,
            rim_help_triggered,
            vacated_low_man_off_xy: None,
            weak_side_xout_ready: false,
        };
    }

    let ball_centered = libm::fabs(handler_xy[1]) < 1.2;

    // 收集 5 名防守人的对位进攻坐标（纯从自身 WorldBelief 与己方 matchups 读取）
    let mut off_xy_by_def = [[rim_xy.0 - attack_dir * 5.0, 0.0]; 5];
    let mut def_active = [false; 5];
    let mut is_on_ball_def = [false; 5];
    let mut off_dist_rim = [99.0_f64; 5];
    let mut off_weak = [false; 5];

    for d_pos in 0..5 {
        let d_slot = def_idx * 5 + d_pos;
        if !belief.actors[d_slot].active {
            continue;
        }
        def_active[d_pos] = true;
        let o_pos = usize::from(matchups[d_pos]).min(4);
        let o_slot = off_idx * 5 + o_pos;
        if has_handler && handler_slot == o_slot {
            is_on_ball_def[d_pos] = true;
        }
        let oxy = if belief.actors[o_slot].active {
            belief.actors[o_slot].pos_xy
        } else {
            belief.actors[d_slot].pos_xy
        };
        off_xy_by_def[d_pos] = oxy;
        off_dist_rim[d_pos] = libm::hypot(rim_xy.0 - oxy[0], rim_xy.1 - oxy[1]);
        off_weak[d_pos] = is_weak_side_y(handler_xy[1], oxy[1]);
    }

    // 1. 选出唯一 LowMan（基于护框可达性）：
    //    - 任何对位已处于油漆区协防半径内（off_dist_rim < 3.5m）的无球防守人始终具备 LowMan 资格（含强侧扣篮位）；
    //    - 外线对位（>= 3.5m）之间优先弱侧最深者，弱侧偏好打破外线平局；
    //    - 平局按 d_pos (0..5) 打破，确保 Home/Away 100% 几何对称。
    let any_weak = (0..5).any(|p| def_active[p] && !is_on_ball_def[p] && off_weak[p]);
    let mut low_man_pos: Option<usize> = None;
    let mut low_man_score = f64::INFINITY;
    for d_pos in 0..5 {
        if !def_active[d_pos] || is_on_ball_def[d_pos] {
            continue;
        }
        let d = off_dist_rim[d_pos];
        // 壳层几何优先：角色标签仅在同侧（弱侧）内部打破平局，绝不反客为主把强侧外线拉成 LowMan
        let role_low_bias = match def_roles[d_pos] {
            DefensiveRole::RimAnchor => -0.60,
            DefensiveRole::Roamer => -0.45,
            DefensiveRole::OffBallChaser => 0.90,
            DefensiveRole::PoaStopper => 0.35,
            DefensiveRole::SwitchWing => 0.0,
        };
        // M11 防守选位博弈（"放谁协防"）：公开球探三分威胁越高越应 Stay Home，非射手对位优先充当自由协防人
        let o_pos_for_d = usize::from(matchups[d_pos]).min(4);
        let o_three = off_three_attrs[o_pos_for_d];
        let gravity_help_bias = if o_three >= 0.78 {
            0.85
        } else if o_three < 0.58 {
            -0.90
        } else {
            0.0
        };
        let ds = &belief.actors[def_idx * 5 + d_pos];
        let d_xy = ds.pos_xy;
        let rim_vx = rim_xy.0 - d_xy[0];
        let rim_vy = rim_xy.1 - d_xy[1];
        let rim_dist = libm::hypot(rim_vx, rim_vy);
        let closing_rim_v = (ds.vel_xy[0] * rim_vx + ds.vel_xy[1] * rim_vy) / rim_dist.max(0.2);
        // 纯公开运动学/位置滞回：已向篮筐沉降或已驻守油漆区低位协防区者获得稳定加权（5 人共识，杜绝双 LowMan 分裂）
        let hyst_low_bonus =
            if closing_rim_v > 0.8 || (rim_dist < 4.4 && (off_weak[d_pos] || d < 3.5)) {
                -0.25
            } else {
                0.0
            };
        let reach_score = (if d < 2.85 {
            // 仅真正贴近篮筐/扣篮位（< 2.85m）的内线对位允许强侧直接胜任护框 LowMan，弱侧仍优先
            d - if off_weak[d_pos] { 0.45 } else { 0.0 }
        } else if any_weak && !off_weak[d_pos] {
            // 任何非贴筐强侧对位绝不抢占弱侧底角 LowMan 职责
            d + 6.5
        } else {
            d
        }) + role_low_bias
            + gravity_help_bias
            + hyst_low_bonus;
        if reach_score + 0.05 < low_man_score {
            low_man_score = reach_score;
            low_man_pos = Some(d_pos);
        }
    }

    // 检查 LowMan 是否已经收缩护框（仅凭自身 WorldBelief 观测其物理位置）
    let mut low_man_collapsed = false;
    let mut vacated_low_man_off_xy = None;
    if let Some(lm_pos) = low_man_pos {
        let lm_slot = def_idx * 5 + lm_pos;
        let lm_xy = belief.actors[lm_slot].pos_xy;
        let lm_d_rim = libm::hypot(rim_xy.0 - lm_xy[0], rim_xy.1 - lm_xy[1]);
        let lm_off_xy = off_xy_by_def[lm_pos];
        let lm_off_gap = libm::hypot(lm_xy[0] - lm_off_xy[0], lm_xy[1] - lm_off_xy[1]);
        if lm_d_rim < 3.65 && lm_off_gap > 2.0 {
            low_man_collapsed = true;
            if lm_pos != pos_idx {
                vacated_low_man_off_xy = Some(lm_off_xy);
            }
        }
    }

    // 2. 选出唯一 NailHelper：在非 LowMan 的弱侧无球防守人中（或球居中时的高位槽位防守人中），
    //    选出最靠近罚球线钉子位（nail_xy）且距钉子位 < 7.8m 的防守人。
    let mut nail_pos: Option<usize> = None;
    let mut best_nail_d = 7.8_f64;
    for d_pos in 0..5 {
        if !def_active[d_pos] || is_on_ball_def[d_pos] || Some(d_pos) == low_man_pos {
            continue;
        }
        let eligible = if ball_centered {
            off_dist_rim[d_pos] >= 4.0 && off_dist_rim[d_pos] <= 9.8
        } else {
            off_weak[d_pos]
        };
        if !eligible {
            continue;
        }
        let oxy = off_xy_by_def[d_pos];
        let role_nail_bias = match def_roles[d_pos] {
            DefensiveRole::Roamer => -1.10,
            DefensiveRole::OffBallChaser => 2.20,
            DefensiveRole::RimAnchor => 0.85,
            DefensiveRole::PoaStopper | DefensiveRole::SwitchWing => 0.0,
        };
        let o_pos_for_nail = usize::from(matchups[d_pos]).min(4);
        let nail_three = off_three_attrs[o_pos_for_nail];
        let nail_gravity_bias = if nail_three >= 0.80 {
            1.40
        } else if nail_three < 0.58 {
            -1.15
        } else {
            0.0
        };
        let ds = &belief.actors[def_idx * 5 + d_pos];
        let d_xy = ds.pos_xy;
        let nail_vx = nail_xy[0] - d_xy[0];
        let nail_vy = nail_xy[1] - d_xy[1];
        let nail_dist = libm::hypot(nail_vx, nail_vy);
        let closing_nail_v = (ds.vel_xy[0] * nail_vx + ds.vel_xy[1] * nail_vy) / nail_dist.max(0.2);
        let hyst_nail_bonus = if closing_nail_v > 0.8 || nail_dist < 2.8 {
            -0.22
        } else {
            0.0
        };
        let d_nail = libm::hypot(oxy[0] - nail_xy[0], oxy[1] - nail_xy[1])
            + role_nail_bias
            + nail_gravity_bias
            + hyst_nail_bonus;
        if d_nail + 0.05 < best_nail_d {
            best_nail_d = d_nail;
            nail_pos = Some(d_pos);
        }
    }

    let role = if Some(pos_idx) == low_man_pos {
        ShellRole::LowMan
    } else if Some(pos_idx) == nail_pos {
        ShellRole::NailHelper
    } else if !ball_centered && is_strong_side_y(handler_xy[1], off_xy_by_def[pos_idx][1]) {
        ShellRole::StrongSideDeny
    } else if ball_centered {
        let d_ball = libm::hypot(
            off_xy_by_def[pos_idx][0] - handler_xy[0],
            off_xy_by_def[pos_idx][1] - handler_xy[1],
        );
        if d_ball < 6.8 {
            ShellRole::StrongSideDeny
        } else {
            ShellRole::WeakSidePerimeter
        }
    } else {
        ShellRole::WeakSidePerimeter
    };

    // 检测弱侧是否已有非 LowMan 无球防守人处于 X-Out 轮转就位区（用于边际 EPV 折扣 LowMan 放空代价）
    let mut weak_side_xout_ready = false;
    if let Some(lm_pos) = low_man_pos {
        let lm_off_xy = off_xy_by_def[lm_pos];
        for d_pos in 0..5 {
            if !def_active[d_pos] || is_on_ball_def[d_pos] || d_pos == lm_pos {
                continue;
            }
            let d_slot = def_idx * 5 + d_pos;
            let d_xy = belief.actors[d_slot].pos_xy;
            let dist_to_lm_off = libm::hypot(d_xy[0] - lm_off_xy[0], d_xy[1] - lm_off_xy[1]);
            let my_o_three = off_three_attrs[usize::from(matchups[d_pos]).min(4)];
            // 若该弱侧轮转队友正在锁防精英射手且距离较远，不视其为免费 X-Out 轮转就位
            if (off_weak[d_pos] || ball_centered)
                && dist_to_lm_off < if my_o_three >= 0.82 { 4.6 } else { 5.8 }
            {
                weak_side_xout_ready = true;
                break;
            }
        }
    }

    ShellAssignment {
        role,
        nail_xy,
        low_man_collapsed,
        handler_penetrating_perimeter,
        handler_beat_primary,
        rim_help_triggered,
        vacated_low_man_off_xy,
        weak_side_xout_ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::harness::BeliefSlot;

    fn nba_geom() -> CourtGeometry {
        CourtGeometry::from_rules(&RuleSet::nba_default().court)
    }

    fn make_slot(x: f64, y: f64) -> BeliefSlot {
        BeliefSlot {
            pos_xy: [x, y],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: 0.0,
            staleness_ticks: 0,
            visible: true,
            active: true,
            has_ball: false,
            dribble_gathered: false,
            action_cue: 0,
            signal_cue: 0,
            signal_target_slot: 0xFF,
        }
    }

    #[test]
    fn shell_assigns_all_five_roles_and_is_home_away_symmetric() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let away_rim = geom.rim_xy(-1.0);
        let matchups = [0u8, 1, 2, 3, 4];

        // Standard 5-out formation with handler on right wing (+y):
        // 0: handler (6.5, 4.5) -> OnBall
        // 1: strong-side corner (11.2, 6.4) -> StrongSideDeny
        // 2: weak-side slot/top (5.8, -1.6) -> NailHelper
        // 3: weak-side wing (7.5, -5.8) -> WeakSidePerimeter
        // 4: weak-side corner (11.4, -6.2) -> LowMan (deepest on weak side)
        let off_pts = [
            (6.5, 4.5),
            (11.2, 6.4),
            (5.8, -1.6),
            (7.5, -5.8),
            (11.4, -6.2),
        ];
        let def_pts = [
            (7.5, 3.8),
            (11.4, 5.2),
            (7.2, -1.0),
            (8.6, -4.5),
            (11.5, -4.2),
        ];

        // Home offense (slots 0..5), Away defense (slots 5..10)
        let mut b_home_off = WorldBelief::default();
        b_home_off.ball.owner_slot = 0;
        for i in 0..5 {
            b_home_off.actors[i] = make_slot(off_pts[i].0, off_pts[i].1);
            b_home_off.actors[5 + i] = make_slot(def_pts[i].0, def_pts[i].1);
        }
        b_home_off.actors[0].has_ball = true;

        // Away offense (slots 5..10) rotated 180°, Home defense (slots 0..5)
        let mut b_away_off = WorldBelief::default();
        b_away_off.ball.owner_slot = 5;
        for i in 0..5 {
            b_away_off.actors[5 + i] = make_slot(-off_pts[i].0, -off_pts[i].1);
            b_away_off.actors[i] = make_slot(-def_pts[i].0, -def_pts[i].1);
        }
        b_away_off.actors[5].has_ball = true;

        let expected = [
            ShellRole::OnBall,
            ShellRole::StrongSideDeny,
            ShellRole::NailHelper,
            ShellRole::WeakSidePerimeter,
            ShellRole::LowMan,
        ];

        for (pos, &exp_role) in expected.iter().enumerate() {
            let away_def = classify_defensive_shell(
                &b_home_off,
                &geom,
                5 + pos,
                0,
                1,
                home_rim,
                1.0,
                &matchups,
                &[DefensiveRole::SwitchWing; 5],
                &[0.70; 5],
                [off_pts[0].0, off_pts[0].1],
                true,
                0,
                false,
                false,
                None,
            );
            let home_def = classify_defensive_shell(
                &b_away_off,
                &geom,
                pos,
                1,
                0,
                away_rim,
                -1.0,
                &matchups,
                &[DefensiveRole::SwitchWing; 5],
                &[0.70; 5],
                [-off_pts[0].0, -off_pts[0].1],
                true,
                5,
                false,
                false,
                None,
            );
            assert_eq!(away_def.role, exp_role, "away defender pos {pos} mismatch");
            assert_eq!(
                home_def.role, away_def.role,
                "Home/Away symmetry broken for defender pos {pos}"
            );
            assert!((home_def.nail_xy[0] + away_def.nail_xy[0]).abs() < 1e-6);
            assert!((home_def.nail_xy[1] + away_def.nail_xy[1]).abs() < 1e-6);
        }
    }

    #[test]
    fn low_man_reachability_keeps_strong_side_paint_matchup_eligible() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let away_rim = geom.rim_xy(-1.0);
        let matchups = [0u8, 1, 2, 3, 4];

        // 4-out-1-in: handler on right wing (+y), dunker-spot big (pos 4) inside paint on strong side (d_rim ~2.3m),
        // weak-side corner (pos 3) at 6.4m. Pos 4 defender must win LowMan by reachability!
        let off_pts = [
            (6.5, 4.5),
            (11.2, 6.4),
            (5.8, -1.6),
            (11.4, -6.2),
            (10.6, 1.5), // strong-side dunker spot (< 3.5m from rim)
        ];
        let def_pts = [
            (7.5, 3.8),
            (11.4, 5.2),
            (7.2, -1.0),
            (11.4, -4.6),
            (11.1, 1.0),
        ];

        let mut b_home = WorldBelief::default();
        b_home.ball.owner_slot = 0;
        let mut b_away = WorldBelief::default();
        b_away.ball.owner_slot = 5;
        for i in 0..5 {
            b_home.actors[i] = make_slot(off_pts[i].0, off_pts[i].1);
            b_home.actors[5 + i] = make_slot(def_pts[i].0, def_pts[i].1);
            b_away.actors[5 + i] = make_slot(-off_pts[i].0, -off_pts[i].1);
            b_away.actors[i] = make_slot(-def_pts[i].0, -def_pts[i].1);
        }
        b_home.actors[0].has_ball = true;
        b_away.actors[5].has_ball = true;

        let away_d4 = classify_defensive_shell(
            &b_home,
            &geom,
            9,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &[0.70; 5],
            [6.5, 4.5],
            true,
            0,
            true,
            false,
            None,
        );
        let home_d4 = classify_defensive_shell(
            &b_away,
            &geom,
            4,
            1,
            0,
            away_rim,
            -1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &[0.70; 5],
            [-6.5, -4.5],
            true,
            5,
            true,
            false,
            None,
        );
        assert_eq!(away_d4.role, ShellRole::LowMan);
        assert_eq!(home_d4.role, ShellRole::LowMan);
    }

    #[test]
    fn scouting_gravity_helps_off_non_shooter_and_stays_home_on_sniper() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let matchups = [0u8, 1, 2, 3, 4];
        // Two weak-side offensive players at comparable distance: pos 3 is an elite 90 3PT sniper,
        // pos 4 is a 45 3PT non-shooter. Pos 4 defender must be chosen as LowMan so pos 3 stays home!
        let off_pts = [
            (6.0, 4.2),   // handler
            (11.0, 6.2),  // strong corner
            (5.5, 1.5),   // strong slot
            (10.8, -5.8), // weak corner elite sniper (slightly closer to rim!)
            (10.2, -5.2), // weak wing non-shooter
        ];
        let mut b = WorldBelief::default();
        b.ball.owner_slot = 0;
        for (i, &(ox, oy)) in off_pts.iter().enumerate() {
            b.actors[i] = make_slot(ox, oy);
            b.actors[5 + i] = make_slot(ox + 0.8, oy * 0.85);
        }
        b.actors[0].has_ball = true;
        let off_threes = [0.80, 0.78, 0.75, 0.90, 0.45];

        let d3 = classify_defensive_shell(
            &b,
            &geom,
            8,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes,
            [6.0, 4.2],
            true,
            0,
            true,
            false,
            None,
        );
        let d4 = classify_defensive_shell(
            &b,
            &geom,
            9,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes,
            [6.0, 4.2],
            true,
            0,
            true,
            false,
            None,
        );
        assert_eq!(
            d4.role,
            ShellRole::LowMan,
            "Non-shooter defender must absorb LowMan help duty"
        );
        assert_ne!(
            d3.role,
            ShellRole::LowMan,
            "Elite corner sniper defender must stay home"
        );
    }

    #[test]
    fn shell_role_hysteresis_and_handler_beat_primary_detection() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let matchups = [0u8, 1, 2, 3, 4];
        let off_pts = [
            (7.5, 2.2),   // handler driving toward rim
            (11.0, 6.0),  // strong corner
            (6.0, 4.5),   // strong wing
            (10.5, -5.2), // weak corner
            (10.2, -4.8), // weak dunker/slot
        ];
        let mut b = WorldBelief::default();
        b.ball.owner_slot = 0;
        for (i, &(ox, oy)) in off_pts.iter().enumerate() {
            b.actors[i] = make_slot(ox, oy);
            b.actors[5 + i] = make_slot(ox + 0.8, oy * 0.85);
        }
        b.actors[0].has_ball = true;
        // Put primary defender (slot 5) BEHIND the driving handler -> handler_beat_primary must trigger
        b.actors[5] = make_slot(6.2, 2.3);
        let off_threes = [0.80, 0.78, 0.75, 0.76, 0.76];

        // Give defender 8 (pos 3) velocity moving toward rim -> public kinematic hysteresis elects pos 3 identically for all defenders
        b.actors[8].vel_xy = [1.5, 1.5];
        let d3 = classify_defensive_shell(
            &b,
            &geom,
            8,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes,
            [7.5, 2.2],
            true,
            0,
            true,
            false,
            None,
        );
        let d4 = classify_defensive_shell(
            &b,
            &geom,
            9,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes,
            [7.5, 2.2],
            true,
            0,
            true,
            false,
            None,
        );
        assert!(
            d3.handler_beat_primary,
            "primary defender behind handler must flag handler_beat_primary"
        );
        assert_eq!(
            d3.role,
            ShellRole::LowMan,
            "rim-closing weak-side defender must elect LowMan"
        );
        assert_ne!(
            d4.role,
            ShellRole::LowMan,
            "peer defender must agree on single LowMan (100% consensus)"
        );
    }

    #[test]
    fn m24_low_man_collapsed_visible_to_self_and_sniper_xout_tightened() {
        let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let home_rim = geom.rim_xy(1.0);
        let mut b = WorldBelief::default();
        let off_pts = [
            [7.5, 2.2],   // handler driving
            [11.0, 6.2],  // strong corner
            [6.5, -2.5],  // weak wing
            [12.0, -6.2], // weak corner sniper
            [9.2, 5.2],   // strong wing
        ];
        // LowMan (slot 8) collapsed near rim; XOut defender (slot 7) at 5.2m from rim
        let def_pts = [
            [6.4, 2.1], // primary beat
            [10.8, 5.2],
            [8.2, -3.5],  // slot 7: 5.2m from rim, guarding sniper
            [11.6, -0.9], // slot 8: LowMan collapsed right by rim (closest weak-side)
            [9.8, 3.2],   // slot 9: strong-side helper
        ];
        for i in 0..5 {
            b.actors[i].active = true;
            b.actors[i].pos_xy = off_pts[i];
            b.actors[5 + i].active = true;
            b.actors[5 + i].pos_xy = def_pts[i];
        }
        let matchups = [0u8, 1, 2, 3, 4];
        let off_threes_sniper = [0.75, 0.75, 0.90, 0.55, 0.85];
        let low_man_self = classify_defensive_shell(
            &b,
            &geom,
            8,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes_sniper,
            [7.5, 2.2],
            true,
            0,
            true,
            false,
            None,
        );
        assert_eq!(low_man_self.role, ShellRole::LowMan);
        assert!(
            low_man_self.low_man_collapsed,
            "LowMan itself must observe low_man_collapsed=true when collapsed near rim"
        );
        let xout_sniper = classify_defensive_shell(
            &b,
            &geom,
            7,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &off_threes_sniper,
            [7.5, 2.2],
            true,
            0,
            true,
            false,
            None,
        );
        assert!(
            !xout_sniper.weak_side_xout_ready,
            "defender guarding >=0.82 sniper at >4.6m must not trigger weak_side_xout_ready"
        );
    }

    #[test]
    fn m26_transition_stop_ball_cross_match_is_bijective_and_180_symmetric() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let away_rim = geom.rim_xy(-1.0);
        let matchups = [0u8, 1, 2, 3, 4];

        // Transition: handler (pos 0) pushes to (3.5, 0.5); nominal defender (pos 0) is beaten far behind (-4.0, 0.5).
        // Defender pos 2 is directly ahead of the ball at (6.5, 0.6) -> must step up to Stop Ball (eff[2]=0),
        // while trailing nominal defender pos 0 symmetrically swaps onto pos 2's man (eff[0]=2).
        let off_pts = [
            (3.5, 0.5),
            (6.0, 5.5),
            (7.5, -5.0),
            (-2.0, 3.0),
            (-3.0, -2.5),
        ];
        let def_pts = [
            (-4.0, 0.5), // pos 0: nominal on-ball defender caught behind!
            (8.5, 4.5),  // pos 1
            (6.5, 0.6),  // pos 2: closest ahead of ball -> Stop Ball
            (9.5, -1.5), // pos 3
            (10.5, 0.5), // pos 4
        ];
        let mut b_home = WorldBelief::default();
        let mut b_away = WorldBelief::default();
        b_home.ball.owner_slot = 0;
        b_away.ball.owner_slot = 5;
        for i in 0..5 {
            b_home.actors[i] = make_slot(off_pts[i].0, off_pts[i].1);
            b_home.actors[5 + i] = make_slot(def_pts[i].0, def_pts[i].1);
            b_away.actors[5 + i] = make_slot(-off_pts[i].0, -off_pts[i].1);
            b_away.actors[i] = make_slot(-def_pts[i].0, -def_pts[i].1);
        }
        b_home.actors[0].has_ball = true;
        b_away.actors[5].has_ball = true;

        let (eff_h, onb_h, cross_h) = resolve_effective_matchups(
            &b_home,
            &geom,
            0,
            1,
            home_rim,
            &matchups,
            true,
            0,
            [3.5, 0.5],
        );
        let (eff_a, onb_a, cross_a) = resolve_effective_matchups(
            &b_away,
            &geom,
            1,
            0,
            away_rim,
            &matchups,
            true,
            5,
            [-3.5, -0.5],
        );
        assert!(
            cross_h && cross_a,
            "transition cross-match must trigger symmetrically"
        );
        assert_eq!(onb_h, Some(2));
        assert_eq!(onb_a, Some(2));
        assert_eq!(
            eff_h, eff_a,
            "180-degree rotated matchups must match identically"
        );
        assert_eq!(
            eff_h,
            [2, 1, 0, 3, 4],
            "bijective 2-cycle swap: stopper takes ball, trailing takes stopper's man"
        );

        // Verify classify_defensive_shell agrees: pos 2 is OnBall, pos 0 is NOT OnBall
        let d2 = classify_defensive_shell(
            &b_home,
            &geom,
            7,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &[0.75; 5],
            [3.5, 0.5],
            true,
            0,
            true,
            false,
            None,
        );
        let d0 = classify_defensive_shell(
            &b_home,
            &geom,
            5,
            0,
            1,
            home_rim,
            1.0,
            &matchups,
            &[DefensiveRole::SwitchWing; 5],
            &[0.75; 5],
            [3.5, 0.5],
            true,
            0,
            true,
            false,
            None,
        );
        assert_eq!(d2.role, ShellRole::OnBall);
        assert_ne!(d0.role, ShellRole::OnBall);
    }

    #[test]
    fn m26_nominal_defender_in_position_keeps_matchup_without_spurious_swap() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let matchups = [0u8, 1, 2, 3, 4];
        let mut b = WorldBelief::default();
        b.ball.owner_slot = 0;
        b.actors[0] = make_slot(5.5, 1.0);
        b.actors[5] = make_slot(6.6, 0.9); // nominal defender right in front (1.1m away, closer to rim)
        for i in 1..5 {
            b.actors[i] = make_slot(7.0 + i as f64 * 0.5, -3.0 + i as f64 * 1.5);
            b.actors[5 + i] = make_slot(7.8 + i as f64 * 0.5, -2.5 + i as f64 * 1.5);
        }
        b.actors[0].has_ball = true;

        let (eff, onb, cross) =
            resolve_effective_matchups(&b, &geom, 0, 1, home_rim, &matchups, true, 0, [5.5, 1.0]);
        assert!(!cross);
        assert_eq!(onb, Some(0));
        assert_eq!(eff, matchups);
    }

    #[test]
    fn m27_halfcourt_minor_trail_does_not_trigger_ephemeral_cross_match() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let matchups = [0, 1, 2, 3, 4];

        // Half-court handler at 5.5m from rim; nominal defender only 0.65m behind & 2.3m away -> no swap
        let mut b = WorldBelief::default();
        b.actors[0] = make_slot(rim_xy.0 - 5.5, 1.0);
        b.actors[0].has_ball = true;
        b.actors[1] = make_slot(rim_xy.0 - 4.0, -4.5);
        b.actors[5] = make_slot(rim_xy.0 - 6.15, 3.2);
        b.actors[6] = make_slot(rim_xy.0 - 4.8, 0.4);
        let (eff_minor, onb_minor, swapped_minor) = resolve_effective_matchups(
            &b,
            &geom,
            0,
            1,
            rim_xy,
            &matchups,
            true,
            0,
            b.actors[0].pos_xy,
        );
        assert!(!swapped_minor, "minor half-court trail must not swap");
        assert_eq!(eff_minor, matchups);
        assert_eq!(onb_minor, Some(0));

        // Severe blow-by: nominal defender > 1.35m behind AND > 3.10m from ball -> stopper steps up
        b.actors[5] = make_slot(rim_xy.0 - 7.5, 3.8);
        let (eff_severe, onb_severe, swapped_severe) = resolve_effective_matchups(
            &b,
            &geom,
            0,
            1,
            rim_xy,
            &matchups,
            true,
            0,
            b.actors[0].pos_xy,
        );
        assert!(swapped_severe, "severe blow-by must trigger cross-match");
        assert_eq!(onb_severe, Some(1));
        assert_eq!(eff_severe[1], 0);
        assert_eq!(eff_severe[0], 1);
    }

    #[test]
    fn m58_kinematic_eta_picks_closing_stopper_over_retreating_peer() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let matchups = [0, 1, 2, 3, 4];

        let mut b = WorldBelief::default();
        // Transition handler pushing toward rim at x = 2.0
        b.actors[0] = make_slot(2.0, 0.0);
        b.actors[0].has_ball = true;
        b.actors[0].vel_xy = [5.0, 0.0];
        // Nominal defender trailing far behind
        b.actors[5] = make_slot(-3.0, 0.5);
        // Two equidistant candidate stoppers ahead of ball: pos 1 moving away, pos 2 closing toward ball
        b.actors[6] = make_slot(6.0, 2.0);
        b.actors[6].vel_xy = [3.5, 2.0];
        b.actors[7] = make_slot(6.0, -2.0);
        b.actors[7].vel_xy = [-2.5, 3.0];

        let (_eff, onb, swapped) = resolve_effective_matchups(
            &b,
            &geom,
            0,
            1,
            rim_xy,
            &matchups,
            true,
            0,
            b.actors[0].pos_xy,
        );
        assert!(swapped);
        assert_eq!(
            onb,
            Some(2),
            "defender closing toward handler must win kinematic ETA stop-ball over retreating peer"
        );
    }

    #[test]
    fn m58_public_kinematic_hysteresis_preserves_unique_low_man_consensus() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let matchups = [0, 1, 2, 3, 4];
        let roles = [DefensiveRole::SwitchWing; 5];
        let threes = [0.70_f32; 5];

        let mut b = WorldBelief::default();
        // Ball on +y wing; two weak-side (-y) defenders at nearly identical rim distances (pos 3 slightly farther by 0.08m)
        b.actors[0] = make_slot(6.5, 4.5);
        b.actors[0].has_ball = true;
        b.actors[1] = make_slot(8.0, 5.0);
        b.actors[2] = make_slot(7.0, -4.5);
        b.actors[3] = make_slot(9.0, -5.08);
        b.actors[4] = make_slot(9.0, -5.00);
        for i in 0..5 {
            b.actors[5 + i] = make_slot(b.actors[i].pos_xy[0] + 0.4, b.actors[i].pos_xy[1] * 0.92);
        }
        // Publicly observable rim-sinking velocity on pos 3 stabilizes LowMan with 5-defender consensus
        b.actors[8].vel_xy = [1.5, 1.8];

        let d3 = classify_defensive_shell(
            &b,
            &geom,
            8,
            0,
            1,
            rim_xy,
            1.0,
            &matchups,
            &roles,
            &threes,
            b.actors[0].pos_xy,
            true,
            0,
            false,
            false,
            Some(ShellRole::LowMan),
        );
        let d4 = classify_defensive_shell(
            &b,
            &geom,
            9,
            0,
            1,
            rim_xy,
            1.0,
            &matchups,
            &roles,
            &threes,
            b.actors[0].pos_xy,
            true,
            0,
            false,
            false,
            None,
        );
        assert_eq!(d3.role, ShellRole::LowMan);
        assert_ne!(
            d4.role,
            ShellRole::LowMan,
            "all defenders must agree on a single unique LowMan via public kinematics"
        );
    }
}
