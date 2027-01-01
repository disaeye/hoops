//! L3 共享空间文法与战术选位模块（Shared Floor Topology + Decentralized Optimal Assignment + Tactical Micro-Positioning）。
//!
//! 严格遵守 Emergence v2.4 边界、0-alloc 确定性与 180° 主客对称原则：
//! - **底盘层（Shared Mental Model）**：由 `(CourtGeometry, CompiledSpacingTopology, attack_dir, handler_xy, handler_is_driving)`
//!   动态生成 5 个互斥的半场进攻几何槽位；持球人锚定其所在槽位后，其余 4 名无球人仅基于自身 `WorldBelief`
//!   与己方 `CoachIntent` 在栈上求解 $4! = 24$ 种排列的最小代价匹配（`< 300ns`、0 堆分配、零读心）。
//! - **战术决策层（Tactical Positioning Refinement）**：在互斥槽位之上，结合传球走廊净空度（避开防守人传球阴影）、
//!   弱侧协防拉伸（Shooter Gravity）与突破清道（Drift & Lift / Weak-Side Dunker）做有界微调。

use crate::engine::l3_cognition::harness::WorldBelief;
use crate::engine::l4_coach::coach_intent::OffensiveRole;
use crate::physics::{CourtGeometry, PlayableBounds};
use crate::tactical_ir::CompiledSpacingTopology;

/// 共享进攻空间不变量阈值（`mod.rs` / `policy.rs` / `off_ball.rs` 单一真相源）
pub const HANDLER_SPACE_COMPROMISED_M: f64 = 3.15;
pub const MATE_SPACE_COMPROMISED_M: f64 = 2.85;
pub const OFF_BALL_SEPARATE_NEED_M: f64 = 3.45;

/// 动态球场空间槽位语义类型（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Top,
    StrongWing,
    WeakWing,
    StrongCorner,
    WeakCorner,
    StrongElbow,
    WeakElbow,
    WeakDunker,
}

/// 单个半场空间槽位（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloorSlot {
    pub xy: [f64; 2],
    pub kind: SlotKind,
}

/// 单名无球球员的去中心化空间分配与战术微调结果（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloorAssignment {
    /// 经由 4! 最小代价匹配得到的本球员专属互斥槽位
    pub assigned_slot: FloorSlot,
    /// 叠加传球阴影规避、射手引力拉伸与突破清道后的最终战术落位点
    pub tactical_xy: [f64; 2],
    /// 本球员在 5 槽位中的索引（0..5）
    pub slot_idx: usize,
    /// 持球人所锚定的槽位索引（0..5）
    pub handler_floor_idx: usize,
    /// 其余 4 个槽位坐标（供拥挤排斥参考）
    pub all_slots: [FloorSlot; 5],
}

/// 4 个无球槽位的全部 $4! = 24$ 种排列（纯常量表，0 堆分配）。
const PERMS_4: [[usize; 4]; 24] = [
    [0, 1, 2, 3],
    [0, 1, 3, 2],
    [0, 2, 1, 3],
    [0, 2, 3, 1],
    [0, 3, 1, 2],
    [0, 3, 2, 1],
    [1, 0, 2, 3],
    [1, 0, 3, 2],
    [1, 2, 0, 3],
    [1, 2, 3, 0],
    [1, 3, 0, 2],
    [1, 3, 2, 0],
    [2, 0, 1, 3],
    [2, 0, 3, 1],
    [2, 1, 0, 3],
    [2, 1, 3, 0],
    [2, 3, 0, 1],
    [2, 3, 1, 0],
    [3, 0, 1, 2],
    [3, 0, 2, 1],
    [3, 1, 0, 2],
    [3, 1, 2, 0],
    [3, 2, 0, 1],
    [3, 2, 1, 0],
];

/// 由编译期空间拓扑派生 5 个半场互斥进攻槽位（兼容 NBA/FIBA，100% Home/Away 180° 旋转对称）。
#[allow(clippy::too_many_arguments)]
pub fn compute_floor_topology(
    geom: &CourtGeometry,
    spacing: &CompiledSpacingTopology,
    attack_dir: f64,
    rim_xy: (f64, f64),
    nav_bounds: PlayableBounds,
    handler_xy: [f64; 2],
    handler_is_driving: bool,
) -> [FloorSlot; 5] {
    let clamp_fc = |x: f64, y: f64| -> [f64; 2] {
        let (cx, cy) = nav_bounds.clamp(x, y);
        let x_fc = if attack_dir > 0.0 {
            cx.max(1.2)
        } else {
            cx.min(-1.2)
        };
        [x_fc, cy]
    };
    let strong_sign = if handler_xy[1] > 0.65 {
        1.0
    } else if handler_xy[1] < -0.65 {
        -1.0
    } else {
        attack_dir
    };
    let mut out = [FloorSlot {
        xy: [0.0, 0.0],
        kind: SlotKind::Top,
    }; 5];
    for (i, anchor) in spacing.anchors.iter().enumerate() {
        let angle = anchor.angle_rad as f64;
        let dist = anchor.dist_rim_m as f64;
        let side = match anchor.side_policy {
            crate::tactical_ir::SidePolicy::Strong => strong_sign,
            crate::tactical_ir::SidePolicy::Weak | crate::tactical_ir::SidePolicy::Mirror => {
                -strong_sign
            }
            crate::tactical_ir::SidePolicy::Center => {
                if angle >= 0.0 {
                    1.0
                } else {
                    -1.0
                }
            }
        };
        let abs_angle = libm::fabs(angle);
        // 物理球场几何约束（兼容 NBA / FIBA，100% 主客 180° 对称）：
        // 1) 底角锚点（abs_angle >= 1.50）按球场真实底角三分线外（corner_three_dist_m + 0.28m）与篮筐齐平落位，
        //    避免极坐标 angle=2.45 被推到篮板后方 (13.8, ±4.47) 的长两分死角；
        // 2) 外线弧顶/侧翼锚点（dist >= 6.8 且非底角）至少落于真实三分弧外 +0.35m，确保射手不踩线。
        let (x, y) = if abs_angle >= 1.50 {
            let corner_y = (geom.corner_three_dist_m + 0.28)
                .min(geom.half_width_m - 0.45)
                .min(nav_bounds.max_y);
            let corner_x = rim_xy.0 + attack_dir * 0.10;
            (corner_x, side * corner_y)
        } else {
            let eff_dist = if dist >= 6.8 {
                dist.max(geom.three_arc_radius_m + 0.35)
            } else {
                dist
            };
            let yy = match anchor.side_policy {
                crate::tactical_ir::SidePolicy::Center => eff_dist * libm::sin(angle),
                _ => side * eff_dist * libm::sin(abs_angle),
            };
            let xx = rim_xy.0 - attack_dir * eff_dist * libm::cos(angle);
            (xx, yy)
        };
        let xy = clamp_fc(x, y);
        let strong_side = matches!(anchor.side_policy, crate::tactical_ir::SidePolicy::Strong);
        let kind = if dist <= 2.35 {
            SlotKind::WeakDunker
        } else if abs_angle <= 0.35 && anchor.side_policy == crate::tactical_ir::SidePolicy::Center
        {
            SlotKind::Top
        } else if abs_angle >= 1.50 {
            if strong_side {
                SlotKind::StrongCorner
            } else {
                SlotKind::WeakCorner
            }
        } else if dist <= 5.9 && abs_angle <= 1.35 {
            if strong_side {
                SlotKind::StrongElbow
            } else {
                SlotKind::WeakElbow
            }
        } else if strong_side {
            SlotKind::StrongWing
        } else {
            SlotKind::WeakWing
        };
        out[i] = FloorSlot { xy, kind };
    }
    // Preserve spacing flow gains as a bounded continuous drift when the handler drives.
    if handler_is_driving {
        let drift = f64::from(spacing.drift_gain).clamp(0.0, 1.5) * 0.20;
        for slot in &mut out {
            match slot.kind {
                SlotKind::StrongCorner => slot.xy[0] += attack_dir * drift,
                SlotKind::StrongWing => slot.xy[0] -= attack_dir * drift,
                _ => {}
            }
            slot.xy = clamp_fc(slot.xy[0], slot.xy[1]);
        }
    }
    let _ = geom;
    out
}

/// 计算单名球员与某空间槽位的角色战术亲和代价（越小越契合）。
#[inline]
fn role_slot_affinity_cost(role: OffensiveRole, three_attr: f32, kind: SlotKind) -> f64 {
    let non_shooter_arc_pen = if three_attr < 0.58 { 2.4 } else { 0.0 };
    match role {
        OffensiveRole::RollBig => match kind {
            SlotKind::WeakDunker => -2.6,
            SlotKind::StrongElbow | SlotKind::WeakElbow => -1.4,
            SlotKind::Top => 0.4 + non_shooter_arc_pen * 0.5,
            SlotKind::StrongCorner | SlotKind::WeakCorner => 1.8 + non_shooter_arc_pen,
            SlotKind::StrongWing | SlotKind::WeakWing => 1.0 + non_shooter_arc_pen * 0.7,
        },
        OffensiveRole::HighPostHub => match kind {
            SlotKind::StrongElbow | SlotKind::WeakElbow => -2.8,
            SlotKind::Top => -0.8,
            SlotKind::WeakDunker => -1.2,
            SlotKind::StrongWing | SlotKind::WeakWing => 0.3,
            SlotKind::StrongCorner | SlotKind::WeakCorner => 1.2 + non_shooter_arc_pen * 0.5,
        },
        OffensiveRole::CornerSpacer => match kind {
            SlotKind::StrongCorner | SlotKind::WeakCorner => -2.2,
            SlotKind::StrongWing | SlotKind::WeakWing => -0.6,
            SlotKind::Top => 0.8,
            SlotKind::StrongElbow | SlotKind::WeakElbow => 1.8,
            SlotKind::WeakDunker => 3.2,
        },
        OffensiveRole::MovementShooter => match kind {
            SlotKind::StrongWing | SlotKind::WeakWing => -1.8,
            SlotKind::StrongCorner | SlotKind::WeakCorner => -1.4,
            SlotKind::Top => -0.6,
            SlotKind::StrongElbow | SlotKind::WeakElbow => 1.4,
            SlotKind::WeakDunker => 3.4,
        },
        OffensiveRole::PopStretchBig => match kind {
            SlotKind::Top => -1.4,
            SlotKind::StrongWing | SlotKind::WeakWing => -1.2,
            SlotKind::StrongElbow | SlotKind::WeakElbow => -1.0,
            SlotKind::StrongCorner | SlotKind::WeakCorner => 0.4,
            SlotKind::WeakDunker => 0.8,
        },
        OffensiveRole::PrimaryInitiator | OffensiveRole::SecondaryCreator => match kind {
            SlotKind::Top => -1.8,
            SlotKind::StrongWing | SlotKind::WeakWing => -1.2,
            SlotKind::StrongCorner | SlotKind::WeakCorner => 0.4,
            SlotKind::StrongElbow | SlotKind::WeakElbow => 0.8,
            SlotKind::WeakDunker => 2.8,
        },
    }
}

/// 去中心化 0-alloc 4! 最优空间槽位分配 + 进攻战术选位微调（每名无球球员独立计算，结果数学互斥）。
#[allow(clippy::too_many_arguments)]
pub fn assign_floor_slot_for_off_ball(
    belief: &WorldBelief,
    geom: &CourtGeometry,
    spacing: &CompiledSpacingTopology,
    slot_roles: &[OffensiveRole; 5],
    team_three_attrs: &[f32; 5],
    slot: usize,
    off_idx: usize,
    def_idx: usize,
    attack_dir: f64,
    rim_xy: (f64, f64),
    nav_bounds: PlayableBounds,
    handler_slot: usize,
    has_handler: bool,
    handler_xy: [f64; 2],
    handler_is_driving: bool,
) -> FloorAssignment {
    let mut all_slots = compute_floor_topology(
        geom,
        spacing,
        attack_dir,
        rim_xy,
        nav_bounds,
        handler_xy,
        handler_is_driving,
    );
    // 挡拆/背打激活时的弱侧提上（Shake & Lift）：拉开顺下与低位空间、创造弱侧跨场传球角（180° 严格对称）
    let screen_or_post_active = !handler_is_driving
        && (0..5).any(|p| {
            let s = off_idx * 5 + p;
            belief.actors[s].active
                && matches!(
                    crate::enums::PlayerActionState::from_u8(belief.actors[s].action_cue),
                    Some(
                        crate::enums::PlayerActionState::SetScreen
                            | crate::enums::PlayerActionState::PostBackdown
                    )
                )
        });
    if screen_or_post_active {
        let lift_arc_r = geom.three_arc_radius_m + 0.48;
        let lift_corner_y = (geom.corner_three_dist_m + 0.22)
            .min(geom.half_width_m - 0.55)
            .min(nav_bounds.max_y);
        for fs in &mut all_slots {
            match fs.kind {
                SlotKind::WeakCorner => {
                    // 严格保持在底角三分线外（绝不向内缩放 y 踩进长两分）
                    let sign_y = if fs.xy[1] >= 0.0 { 1.0 } else { -1.0 };
                    let (lx, ly) = nav_bounds.clamp(
                        fs.xy[0] - attack_dir * 0.75,
                        sign_y * lift_corner_y.max(libm::fabs(fs.xy[1])),
                    );
                    fs.xy = [lx, ly];
                }
                SlotKind::WeakWing => {
                    // 沿三分弧切向上提，硬约束保持在三分线外（>= arc_r）
                    let sign_y = if fs.xy[1] >= 0.0 { 1.0 } else { -1.0 };
                    let theta = sign_y * 0.62;
                    let (lx, ly) = nav_bounds.clamp(
                        rim_xy.0 - attack_dir * lift_arc_r * libm::cos(theta),
                        lift_arc_r * libm::sin(theta),
                    );
                    let lx_fc = if attack_dir > 0.0 {
                        lx.max(1.2)
                    } else {
                        lx.min(-1.2)
                    };
                    fs.xy = [lx_fc, ly];
                }
                _ => {}
            }
        }
    }

    // 若有合法己方持球人则以其为锚点；传球飞行/无主球时按距 handler_xy 最近的活跃己方球员确定锚点（平局取最小 pos，严格保持 180° 对称）
    let anchor_pos_opt =
        if has_handler && handler_slot / 5 == off_idx && belief.actors[handler_slot].active {
            Some(handler_slot % 5)
        } else {
            let mut best_pos: Option<usize> = None;
            let mut best_d = f64::INFINITY;
            for pos in 0..5 {
                let p_slot = off_idx * 5 + pos;
                if !belief.actors[p_slot].active {
                    continue;
                }
                let p_xy = belief.actors[p_slot].pos_xy;
                let d = libm::hypot(p_xy[0] - handler_xy[0], p_xy[1] - handler_xy[1]);
                if d + 1e-6 < best_d {
                    best_d = d;
                    best_pos = Some(pos);
                }
            }
            best_pos
        };

    let mut off_ball_positions = [0usize; 4];
    let mut ob_count = 0usize;
    let mut my_ob_idx: Option<usize> = None;
    let my_pos = slot % 5;
    for pos in 0..5 {
        let p_slot = off_idx * 5 + pos;
        if Some(pos) == anchor_pos_opt || !belief.actors[p_slot].active {
            continue;
        }
        if ob_count < 4 {
            if pos == my_pos {
                my_ob_idx = Some(ob_count);
            }
            off_ball_positions[ob_count] = pos;
            ob_count += 1;
        }
    }

    let anchor_xy = anchor_pos_opt
        .map(|p| belief.actors[off_idx * 5 + p].pos_xy)
        .unwrap_or(handler_xy);

    // 预计算锚点球员及至多 4 名活跃无球队友到全部 5 个拓扑槽位的代价矩阵（含横穿持球人路径惩罚）
    let mut h_slot_cost = [0.0_f64; 5];
    for (idx, fs) in all_slots.iter().enumerate() {
        h_slot_cost[idx] = libm::hypot(fs.xy[0] - anchor_xy[0], fs.xy[1] - anchor_xy[1]) * 1.45;
    }

    let mut ob_cost_5 = [[0.0_f64; 5]; 4];
    for i in 0..ob_count {
        let pos = off_ball_positions[i];
        let p_slot = off_idx * 5 + pos;
        let p_xy = belief.actors[p_slot].pos_xy;
        let role = slot_roles[pos];
        let three_a = team_three_attrs[pos];
        let d_p_to_h = libm::hypot(handler_xy[0] - p_xy[0], handler_xy[1] - p_xy[1]);
        for (s_idx, fs) in all_slots.iter().enumerate() {
            let dist = libm::hypot(fs.xy[0] - p_xy[0], fs.xy[1] - p_xy[1]);
            let cross_side_pen = if p_xy[1] * fs.xy[1] < -1.5 && p_xy[0] * attack_dir > 1.0 {
                1.35
            } else {
                0.0
            };
            // 若从当前位置直奔目标槽位的线段会擦过持球人个人空间 (< 2.15m)，施加显著交叉惩罚
            let mut handler_cross_pen = 0.0_f64;
            if has_handler && d_p_to_h > 2.1 && dist > 1.0 {
                let vx = fs.xy[0] - p_xy[0];
                let vy = fs.xy[1] - p_xy[1];
                let v2 = vx * vx + vy * vy;
                let t = (((handler_xy[0] - p_xy[0]) * vx + (handler_xy[1] - p_xy[1]) * vy) / v2)
                    .clamp(0.0, 1.0);
                if t > 0.08 && t < 0.92 {
                    let px = p_xy[0] + vx * t;
                    let py = p_xy[1] + vy * t;
                    let seg_d = libm::hypot(handler_xy[0] - px, handler_xy[1] - py);
                    if seg_d < 2.15 {
                        handler_cross_pen = (2.15 - seg_d) * 2.2;
                    }
                }
            }
            // 战术角色亲和度为主导，距离代价用于左右镜像与空位补位（Fill & Replace）裁定，防止就近距离每帧洗牌打乱战术分工
            ob_cost_5[i][s_idx] = dist * 0.38
                + role_slot_affinity_cost(role, three_a, fs.kind) * 1.35
                + cross_side_pen
                + handler_cross_pen;
        }
    }

    // 5 人联合最优分配（5 × 4! = 120 组合，0-alloc）：防止持球人抢占已在位底角队友的槽位并引发对穿碰撞
    let mut handler_floor_idx = 0usize;
    let mut best_open_slots = [1usize, 2, 3, 4];
    let mut best_perm = PERMS_4[0];
    let mut best_total = f64::INFINITY;
    for (h_idx, &h_cost) in h_slot_cost.iter().enumerate() {
        let mut open_s = [0usize; 4];
        let mut oc = 0usize;
        for idx in 0..5 {
            if idx != h_idx && oc < 4 {
                open_s[oc] = idx;
                oc += 1;
            }
        }
        for perm in &PERMS_4 {
            let mut total = h_cost;
            for i in 0..ob_count {
                let s_idx = open_s[perm[i]];
                total += ob_cost_5[i][s_idx];
            }
            if total + 1e-6 < best_total {
                best_total = total;
                handler_floor_idx = h_idx;
                best_open_slots = open_s;
                best_perm = *perm;
            }
        }
    }

    let assigned_floor_idx = if Some(my_pos) == anchor_pos_opt {
        handler_floor_idx
    } else if let Some(ob_i) = my_ob_idx {
        best_open_slots[best_perm[ob_i]]
    } else {
        0
    };
    let assigned_slot = all_slots[assigned_floor_idx];

    // 4. 战术选位微调：在专属槽位 ±1.25m 范围内优化传球视野（避开防守阴影）与射手牵制拉伸
    let tactical_xy = refine_tactical_spot(
        belief,
        geom,
        assigned_slot,
        team_three_attrs[my_pos],
        def_idx,
        attack_dir,
        rim_xy,
        nav_bounds,
        handler_xy,
        has_handler,
    );

    FloorAssignment {
        assigned_slot,
        tactical_xy,
        slot_idx: assigned_floor_idx,
        handler_floor_idx,
        all_slots,
    }
}

/// 进攻战术选位微调：
/// 1. 传球阴影规避：若防守人遮挡 `handler -> spot` 传球走廊，沿三分弧切线微调打开传球角度；
/// 2. 弱侧射手拉伸：高三分射手在弱侧微幅外扩至最佳牵制位，拉长协防人扑防路径。
#[allow(clippy::too_many_arguments)]
fn refine_tactical_spot(
    belief: &WorldBelief,
    geom: &CourtGeometry,
    assigned: FloorSlot,
    three_attr: f32,
    def_idx: usize,
    attack_dir: f64,
    rim_xy: (f64, f64),
    nav_bounds: PlayableBounds,
    handler_xy: [f64; 2],
    has_handler: bool,
) -> [f64; 2] {
    if !has_handler
        || matches!(
            assigned.kind,
            SlotKind::WeakDunker | SlotKind::StrongElbow | SlotKind::WeakElbow
        )
    {
        return assigned.xy;
    }

    let base = assigned.xy;
    let rx = base[0] - rim_xy.0;
    let ry = base[1] - rim_xy.1;
    let r_len = libm::hypot(rx, ry).max(1.0);
    // 沿三分弧切向单位向量
    let tx = -ry / r_len;
    let ty = rx / r_len;

    let clamp_fc = |x: f64, y: f64| -> [f64; 2] {
        let (cx, cy) = nav_bounds.clamp(x, y);
        let x_fc = if attack_dir > 0.0 {
            cx.max(1.2)
        } else {
            cx.min(-1.2)
        };
        [x_fc, cy]
    };

    // 评估基准点与左右切向微调点的传球走廊净空度 + 防守空位度
    let candidates = [
        base,
        clamp_fc(base[0] + tx * 0.95, base[1] + ty * 0.95),
        clamp_fc(base[0] - tx * 0.95, base[1] - ty * 0.95),
    ];

    let mut best_xy = base;
    let mut best_score = f64::NEG_INFINITY;
    for (ci, &c_xy) in candidates.iter().enumerate() {
        let px = c_xy[0] - handler_xy[0];
        let py = c_xy[1] - handler_xy[1];
        let p_len = libm::hypot(px, py).max(0.2);
        let pux = px / p_len;
        let puy = py / p_len;

        let mut min_lane_clear = 4.0_f64;
        let mut min_def_dist = 6.0_f64;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            if !belief.actors[d_slot].active {
                continue;
            }
            let dxy = belief.actors[d_slot].pos_xy;
            let dd = libm::hypot(dxy[0] - c_xy[0], dxy[1] - c_xy[1]);
            if dd < min_def_dist {
                min_def_dist = dd;
            }
            // 计算防守人到 `handler -> c_xy` 传球线段的垂直距离
            let vx = dxy[0] - handler_xy[0];
            let vy = dxy[1] - handler_xy[1];
            let proj = vx * pux + vy * puy;
            if proj > 0.6 && proj < p_len - 0.5 {
                let perp = libm::fabs(vx * puy - vy * pux);
                if perp < min_lane_clear {
                    min_lane_clear = perp;
                }
            }
        }
        // 保持在合法三分射程外（对高射手额外奖励）
        let is_three = geom.is_in_frontcourt_three_range(
            c_xy[0],
            c_xy[1],
            attack_dir,
            geom.three_arc_radius_m + 1.4,
        );
        let three_bonus = if is_three && three_attr >= 0.72 {
            0.18
        } else {
            0.0
        };
        let stay_bias = if ci == 0 { 0.48 } else { 0.0 };
        let score =
            min_lane_clear.min(2.2) * 0.55 + min_def_dist.min(3.5) * 0.35 + three_bonus + stay_bias;
        if score > best_score {
            best_score = score;
            best_xy = c_xy;
        }
    }
    best_xy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::l3_cognition::harness::WorldBelief;

    fn nba_geom() -> CourtGeometry {
        CourtGeometry::from_rules(&hoops_spec::RuleSet::nba_default().court)
    }

    fn fiba_geom() -> CourtGeometry {
        CourtGeometry::from_rules(&hoops_spec::RuleSet::fiba_default().court)
    }

    fn anchor(
        dist_rim_m: f32,
        angle_rad: f32,
        side_policy: hoops_spec::SidePolicy,
    ) -> hoops_spec::CompiledSpacingAnchor {
        hoops_spec::CompiledSpacingAnchor {
            dist_rim_m,
            angle_rad,
            side_policy,
            float_radius_m: 0.7,
            role_id: 0,
        }
    }

    fn spacing(
        topology_id: u16,
        anchors: [hoops_spec::CompiledSpacingAnchor; 5],
    ) -> CompiledSpacingTopology {
        CompiledSpacingTopology {
            topology_id,
            anchors,
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        }
    }

    fn topo_five() -> CompiledSpacingTopology {
        use hoops_spec::SidePolicy::*;
        spacing(
            0,
            [
                anchor(7.2, 0.0, Center),
                anchor(7.0, 0.55, Strong),
                anchor(7.0, -0.55, Weak),
                anchor(7.0, 2.45, Strong),
                anchor(7.0, -2.45, Weak),
            ],
        )
    }

    fn topo_four() -> CompiledSpacingTopology {
        use hoops_spec::SidePolicy::*;
        spacing(
            1,
            [
                anchor(1.3, 0.0, Center),
                anchor(7.0, 2.45, Strong),
                anchor(7.0, -2.45, Weak),
                anchor(7.2, 0.6, Strong),
                anchor(7.2, -0.6, Weak),
            ],
        )
    }

    fn topo_horns() -> CompiledSpacingTopology {
        use hoops_spec::SidePolicy::*;
        spacing(
            2,
            [
                anchor(4.6, 0.78, Strong),
                anchor(4.6, -0.78, Weak),
                anchor(7.0, 2.45, Strong),
                anchor(7.0, -2.45, Weak),
                anchor(7.2, 0.0, Center),
            ],
        )
    }

    fn topo_split() -> CompiledSpacingTopology {
        use hoops_spec::SidePolicy::*;
        spacing(
            3,
            [
                anchor(7.2, 0.0, Center),
                anchor(4.6, 0.78, Strong),
                anchor(7.0, -0.55, Weak),
                anchor(7.0, 2.45, Strong),
                anchor(7.0, -2.45, Weak),
            ],
        )
    }

    #[test]
    fn floor_topology_slots_are_mutually_well_separated_nba_and_fiba() {
        for geom in [nba_geom(), fiba_geom()] {
            let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
            let rim = geom.rim_xy(1.0);
            for (topo_idx, spacing) in [topo_five(), topo_four(), topo_horns(), topo_split()]
                .iter()
                .enumerate()
            {
                let slots =
                    compute_floor_topology(&geom, spacing, 1.0, rim, bounds, [4.5, 1.5], false);
                for i in 0..5 {
                    for j in (i + 1)..5 {
                        let d = libm::hypot(
                            slots[i].xy[0] - slots[j].xy[0],
                            slots[i].xy[1] - slots[j].xy[1],
                        );
                        assert!(
                            d >= 3.4,
                            "Slots {i} and {j} too close ({d:.2}m) for topology {topo_idx}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn decentralized_assignment_is_mutually_exclusive_and_home_away_symmetric() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let roles = [
            OffensiveRole::PrimaryInitiator,
            OffensiveRole::MovementShooter,
            OffensiveRole::CornerSpacer,
            OffensiveRole::PopStretchBig,
            OffensiveRole::RollBig,
        ];
        let threes = [0.82, 0.88, 0.85, 0.76, 0.42];

        // Home offense attacking +X
        let mut b_home = WorldBelief::default();
        let home_pos = [
            [5.0, 1.2],
            [6.2, 4.5],
            [11.0, 5.8],
            [6.5, -3.5],
            [9.8, -2.5],
        ];
        for (i, &pos) in home_pos.iter().enumerate() {
            b_home.actors[i].active = true;
            b_home.actors[i].pos_xy = pos;
        }
        let mut assigned_indices = [false; 5];
        let mut home_targets = [[0.0; 2]; 5];
        for (s, home_target) in home_targets.iter_mut().enumerate().skip(1) {
            let res = assign_floor_slot_for_off_ball(
                &b_home,
                &geom,
                &topo_four(),
                &roles,
                &threes,
                s,
                0,
                1,
                1.0,
                geom.rim_xy(1.0),
                bounds,
                0,
                true,
                home_pos[0],
                false,
            );
            assert_ne!(
                res.slot_idx, res.handler_floor_idx,
                "Off-ball slot collided with handler"
            );
            assert!(
                !assigned_indices[res.slot_idx],
                "Duplicate off-ball slot assigned"
            );
            assigned_indices[res.slot_idx] = true;
            *home_target = res.tactical_xy;
        }

        // Away offense attacking -X (exact 180-degree rotation)
        let mut b_away = WorldBelief::default();
        for (i, &pos) in home_pos.iter().enumerate() {
            b_away.actors[5 + i].active = true;
            b_away.actors[5 + i].pos_xy = [-pos[0], -pos[1]];
        }
        for (s, &home_target) in home_targets.iter().enumerate().skip(1) {
            let res = assign_floor_slot_for_off_ball(
                &b_away,
                &geom,
                &topo_four(),
                &roles,
                &threes,
                5 + s,
                1,
                0,
                -1.0,
                geom.rim_xy(-1.0),
                bounds,
                5,
                true,
                [-home_pos[0][0], -home_pos[0][1]],
                false,
            );
            assert!(
                libm::fabs(res.tactical_xy[0] + home_target[0]) < 1e-4
                    && libm::fabs(res.tactical_xy[1] + home_target[1]) < 1e-4,
                "180-degree symmetry broken for slot {s}: home={:?}, away={:?}",
                home_targets[s],
                res.tactical_xy
            );
        }
    }

    #[test]
    fn floor_assignment_handles_loose_ball_all_five_and_shorthanded_four_without_collision() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let roles = [
            OffensiveRole::PrimaryInitiator,
            OffensiveRole::MovementShooter,
            OffensiveRole::CornerSpacer,
            OffensiveRole::PopStretchBig,
            OffensiveRole::RollBig,
        ];
        let threes = [0.82, 0.88, 0.85, 0.76, 0.42];
        let pos5 = [
            [5.0, 1.2],
            [6.2, 4.5],
            [11.0, 5.8],
            [6.5, -3.5],
            [9.8, -2.5],
        ];
        // Case 1: !has_handler (pass in flight / loose ball) — all 5 active players must get 5 distinct slots
        let mut b_loose = WorldBelief::default();
        for (i, &p) in pos5.iter().enumerate() {
            b_loose.actors[i].active = true;
            b_loose.actors[i].pos_xy = p;
        }
        let mut seen = [false; 5];
        for s in 0..5 {
            let res = assign_floor_slot_for_off_ball(
                &b_loose,
                &geom,
                &topo_five(),
                &roles,
                &threes,
                s,
                0,
                1,
                1.0,
                geom.rim_xy(1.0),
                bounds,
                0,
                false,
                [5.5, 1.0],
                false,
            );
            assert!(
                !seen[res.slot_idx],
                "Duplicate slot {} under !has_handler",
                res.slot_idx
            );
            seen[res.slot_idx] = true;
        }

        // Case 2: Shorthanded 4 active players (slot 4 inactive) — 3 active off-ball players get 3 distinct non-handler slots
        let mut b_short = WorldBelief::default();
        for (i, &p) in pos5.iter().take(4).enumerate() {
            b_short.actors[i].active = true;
            b_short.actors[i].pos_xy = p;
        }
        let mut seen4 = [false; 5];
        for s in 1..4 {
            let res = assign_floor_slot_for_off_ball(
                &b_short,
                &geom,
                &topo_four(),
                &roles,
                &threes,
                s,
                0,
                1,
                1.0,
                geom.rim_xy(1.0),
                bounds,
                0,
                true,
                pos5[0],
                false,
            );
            assert_ne!(res.slot_idx, res.handler_floor_idx);
            assert!(
                !seen4[res.slot_idx],
                "Duplicate slot {} under shorthanded 4v5",
                res.slot_idx
            );
            seen4[res.slot_idx] = true;
        }
    }

    #[test]
    fn m45_shake_and_lift_preserves_three_point_arc_and_180_symmetry() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let rim_h = geom.rim_xy(1.0);
        let rim_a = geom.rim_xy(-1.0);
        let roles = [
            OffensiveRole::PrimaryInitiator,
            OffensiveRole::MovementShooter,
            OffensiveRole::CornerSpacer,
            OffensiveRole::PopStretchBig,
            OffensiveRole::RollBig,
        ];
        let threes = [0.84, 0.88, 0.86, 0.78, 0.40];
        let home_pos = [
            [5.5, 2.2],
            [6.4, -4.5],
            [11.8, -6.8],
            [11.6, 6.7],
            [6.8, 1.5],
        ];
        let mut b_home = WorldBelief::default();
        let mut b_away = WorldBelief::default();
        for (i, &pos) in home_pos.iter().enumerate() {
            b_home.actors[i].active = true;
            b_home.actors[i].pos_xy = pos;
            b_home.actors[i].has_ball = i == 0;
            if i == 4 {
                b_home.actors[i].action_cue = crate::enums::PlayerActionState::SetScreen as u8;
            }
            b_away.actors[5 + i].active = true;
            b_away.actors[5 + i].pos_xy = [-pos[0], -pos[1]];
            b_away.actors[5 + i].has_ball = i == 0;
            if i == 4 {
                b_away.actors[5 + i].action_cue = crate::enums::PlayerActionState::SetScreen as u8;
            }
        }
        for (topo_idx, spacing) in [topo_five(), topo_four(), topo_horns(), topo_split()]
            .iter()
            .enumerate()
        {
            for pos_idx in 1..5 {
                let a_h = assign_floor_slot_for_off_ball(
                    &b_home,
                    &geom,
                    spacing,
                    &roles,
                    &threes,
                    pos_idx,
                    0,
                    1,
                    1.0,
                    rim_h,
                    bounds,
                    0,
                    true,
                    home_pos[0],
                    false,
                );
                let a_a = assign_floor_slot_for_off_ball(
                    &b_away,
                    &geom,
                    spacing,
                    &roles,
                    &threes,
                    5 + pos_idx,
                    1,
                    0,
                    -1.0,
                    rim_a,
                    bounds,
                    5,
                    true,
                    [-home_pos[0][0], -home_pos[0][1]],
                    false,
                );
                let sh = a_h.assigned_slot;
                let sa = a_a.assigned_slot;
                assert_eq!(sh.kind, sa.kind);
                assert!(
                    (sh.xy[0] + sa.xy[0]).abs() < 1e-6 && (sh.xy[1] + sa.xy[1]).abs() < 1e-6,
                    "Shake & Lift assignment must be 180-deg symmetric for topology {topo_idx} pos={pos_idx}: h={:?} a={:?}",
                    sh.xy,
                    sa.xy
                );
                if matches!(sh.kind, SlotKind::WeakCorner | SlotKind::WeakWing) {
                    assert!(
                        geom.is_three_pointer(sh.xy[0], sh.xy[1], 1.0),
                        "Shake & Lift {:?} must stay strictly outside 3PT line for topology {topo_idx}: xy={:?}",
                        sh.kind,
                        sh.xy
                    );
                }
            }
        }
    }
}
