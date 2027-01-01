//! L3 运动转译与动作提交层（Motor Translation & Action Commit）。
//!
//! 职责：
//! 1. 将全部 10 名球员唯一的 `ActiveIntent` 转译为单一 `MotorCommand`（彻底取代双轨混合）；
//! 2. 提交持球动作（投篮起跳/释放、传球发起、突破/背打步法），调用既有 L2 规则接口闭环。
//! 3. 绝不跨队写入防守状态，绝无 `sin(phase)` 伪摆动。

use crate::engine::l1_physics::{feasibility, kinematics::begin_live_dribble};
use crate::engine::l2_rules::shot_execution::{shot_action_for, shot_windup_for};
use crate::engine::l3_cognition::harness::{
    abort_flags, IntentKind, MotorCommand, PublicCue, SpeedMode, WorldBelief,
};
use crate::engine::SimulationEngine;
use crate::enums::{
    BallState, CommandSide, DribbleStatus, GamePhase, PlayerActionState, ROSTER_IDX_NONE,
};
use crate::events::GameRecordEventPayload;
use crate::model::{PnrAuditEvent, BALL_RADIUS_M};
use crate::resolve::ShotForm;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::canonical_actor_id;
use crate::state::{
    CourtSlot, PassFlightContext, PendingShotRelease, ShotLifecycleState, ShotPhase,
};
use hoops_spec::AttrIdx;

/// 连续短程物理碰撞避让（L3 运动层切向 ORCA + 突破走廊侧向让道，0-alloc、确定性、仅消费个体 `WorldBelief`）。
///
/// 职责严格与 L3 战术拉开空间（`floor_spacing` / `eval_spot_epv`）解耦：
/// 1. **物理身体净空（ORCA 半空间切向绕行）**：仅在真实人体碰撞包络内（无球 ~1.45m 软包络 / ~0.95m 核心，
///    持球人运球包络 ~1.75m / ~1.15m，防守 ~1.15m / ~0.80m）滤除朝队友撞击的法向分量并切向分流，
///    **绝不把前场战术意图归零（无 `eff_horizon = 0` 硬编码），绝不把身后进攻队友往后场倒推**；
/// 2. **突破走廊侧向清道（Force 2）**：无球进攻队友纯侧向让出持球人高速突破走廊；
/// 3. 对持球人自身、`avoidance_exempt`（掩护人/接球/出界回归）、`holding_screen` 与充分拉开的静止射手完全零扰动。
#[allow(clippy::too_many_arguments)]
#[inline]
pub(in crate::engine::l3_cognition) fn apply_local_potential_field(
    belief: &WorldBelief,
    slot: usize,
    team_idx: usize,
    off_idx: usize,
    intent_kind: IntentKind,
    intent_target_slot: u8,
    team_attack_dir: f64,
    is_ball_handler: bool,
    avoidance_exempt: bool,
    holding_screen: bool,
    is_rebound_scramble: bool,
    max_decel_mps2: f64,
    raw_target_xy: [f64; 2],
) -> ([f64; 2], bool) {
    // 物理人体净空半径（2x 肩宽 + 步幅余量），与 L3 战术空间阈值（3.45m）严格解耦
    const OFF_BODY_SOFT_M: f64 = 1.45;
    const OFF_BODY_CORE_M: f64 = 0.95;
    const HANDLER_BODY_SOFT_M: f64 = 1.75;
    const HANDLER_BODY_CORE_M: f64 = 1.15;
    const DEF_BODY_SOFT_M: f64 = 1.15;
    const DEF_BODY_CORE_M: f64 = 0.80;
    const HUMAN_REACTION_S: f64 = 0.18;
    const DRIVE_CORRIDOR_LEN_M: f64 = 4.8;
    const DRIVE_CORRIDOR_HALF_W_M: f64 = 2.65;
    const MAX_OFFSET_M: f64 = 3.15;
    const LOCAL_HORIZON_M: f64 = 2.40;

    let a_decel = max_decel_mps2.max(2.5);
    let rebound_box_compact = is_rebound_scramble
        || matches!(intent_kind, IntentKind::CrashBoard | IntentKind::BoxOut);
    // 第一性原理：持球人拥有球权空间主权，运动层局部避让仅作用于无球物理碰撞回避
    if slot >= 10
        || !belief.actors[slot].active
        || is_ball_handler
        || avoidance_exempt
        || holding_screen
        || intent_kind == IntentKind::Shoot
    {
        return (raw_target_xy, false);
    }

    let my_xy = belief.actors[slot].pos_xy;
    let my_vel = belief.actors[slot].vel_xy;
    let my_spd = libm::hypot(my_vel[0], my_vel[1]);
    let my_pos = slot % 5;

    let raw_dx = raw_target_xy[0] - my_xy[0];
    let raw_dy = raw_target_xy[1] - my_xy[1];
    let d_raw = libm::hypot(raw_dx, raw_dy);
    let (goal_ux, goal_uy) = if d_raw > 1.0e-4 {
        (raw_dx / d_raw, raw_dy / d_raw)
    } else {
        (0.0, 0.0)
    };

    let mut off_x = 0.0_f64;
    let mut off_y = 0.0_f64;
    let is_closest_rebounder = if rebound_box_compact {
        let my_ball_d = libm::hypot(
            my_xy[0] - belief.ball.pos_xy[0],
            my_xy[1] - belief.ball.pos_xy[1],
        );
        (0..5).all(|t_pos| {
            let t_slot = team_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                true
            } else {
                let td = libm::hypot(
                    belief.actors[t_slot].pos_xy[0] - belief.ball.pos_xy[0],
                    belief.actors[t_slot].pos_xy[1] - belief.ball.pos_xy[1],
                );
                my_ball_d <= td + 1.0e-6
            }
        })
    } else {
        false
    };

    // Force 1: 物理身体包络避让（核心重叠轻柔分离 + 切向绕行，绝不以 3.5m 战术距把人往后场推）
    for t_pos in 0..5 {
        let t_slot = team_idx * 5 + t_pos;
        if t_slot == slot {
            continue;
        }
        let tb = &belief.actors[t_slot];
        if !tb.active {
            continue;
        }
        let dx = my_xy[0] - tb.pos_xy[0];
        let dy = my_xy[1] - tb.pos_xy[1];
        let d = libm::hypot(dx, dy);
        if (!tb.visible && tb.staleness_ticks > 8 && d > 3.5) || d > 3.5 {
            continue;
        }
        let is_screen_beneficiary =
            intent_kind == IntentKind::SetScreen && t_slot == usize::from(intent_target_slot);
        if team_idx == off_idx
            && !is_screen_beneficiary
            && super::chain_physics::is_coop_spacing_partner(
                intent_kind,
                intent_target_slot,
                slot,
                is_ball_handler,
                t_slot,
                tb,
            )
        {
            continue;
        }
        let is_non_screen_offball_to_handler = team_idx == off_idx
            && !is_ball_handler
            && tb.has_ball
            && intent_kind != IntentKind::SetScreen;
        let is_defense = team_idx != off_idx;
        if rebound_box_compact && is_closest_rebounder {
            continue;
        }
        let (rx, ry) = if d > 1.0e-4 {
            (dx / d, dy / d)
        } else {
            (
                0.0,
                team_attack_dir * if my_pos > t_pos { 1.0 } else { -1.0 },
            )
        };
        // 真实物理相对收敛速度（不伪造 2.8 m/s 虚拟制动距膨胀半径）
        let rel_vx = tb.vel_xy[0] - my_vel[0];
        let rel_vy = tb.vel_xy[1] - my_vel[1];
        let closing_v = (rel_vx * rx + rel_vy * ry).max(0.0);
        let braking_dist = if is_defense || is_screen_beneficiary {
            0.0
        } else {
            (closing_v * HUMAN_REACTION_S + (closing_v * closing_v) / (2.0 * a_decel)).min(0.85)
        };
        let in_attack_half = !is_defense && my_xy[0] * team_attack_dir > -1.0;
        let base_soft = if is_screen_beneficiary {
            1.05
        } else if intent_kind == IntentKind::SetScreen {
            1.15
        } else if rebound_box_compact {
            1.35
        } else if is_non_screen_offball_to_handler {
            if in_attack_half { 3.00 } else { HANDLER_BODY_SOFT_M }
        } else if is_defense {
            DEF_BODY_SOFT_M
        } else if in_attack_half {
            2.45
        } else {
            OFF_BODY_SOFT_M
        };
        let base_core = if is_screen_beneficiary {
            0.80
        } else if intent_kind == IntentKind::SetScreen {
            0.88
        } else if rebound_box_compact {
            1.00
        } else if is_non_screen_offball_to_handler {
            if in_attack_half { 2.25 } else { HANDLER_BODY_CORE_M }
        } else if is_defense {
            DEF_BODY_CORE_M
        } else if in_attack_half {
            1.85
        } else {
            OFF_BODY_CORE_M
        };
        let soft_r = (base_soft + braking_dist * 0.55).min(2.75);
        let core_r = (base_core + braking_dist * 0.35).min(soft_r);

        let d_cpa = if !is_defense {
            let dvx = -rel_vx;
            let dvy = -rel_vy;
            let dv2 = dvx * dvx + dvy * dvy;
            let t_stop = (closing_v / a_decel + HUMAN_REACTION_S).clamp(HUMAN_REACTION_S, 0.55);
            let t_cpa = if dv2 > 1.0e-4 {
                (-(dx * dvx + dy * dvy) / dv2).clamp(0.0, t_stop)
            } else {
                0.0
            };
            libm::hypot(dx + dvx * t_cpa, dy + dvy * t_cpa)
        } else {
            d
        };
        let d_eff = d.min(d_cpa);
        if d_eff < soft_r {
            let norm = ((soft_r - d_eff) / soft_r).clamp(0.0, 1.0);
            let core_norm = ((core_r - d_eff).max(0.0) / core_r).clamp(0.0, 1.0);

            // 1) 当目标是远离或静止时（d_raw <= 0.35），使用轻柔径向分离避免身体重叠；
            //    当球员正朝远方目标行进（d_raw > 0.35）且队友挡在前进方向上时，
            //    将排斥力主要转为**切向绕行**，绝不把进攻人往反方向（后场）推！
            let goal_into_mate = -(goal_ux * rx + goal_uy * ry);
            let is_blocking_forward_path = d_raw > 0.35 && goal_into_mate > 0.25;
            if is_blocking_forward_path {
                // 选择与目标方向对齐度更高的一侧切线（严格 180° 旋转对称）
                let tx_l = -ry;
                let ty_l = rx;
                let side_dot = goal_ux * tx_l + goal_uy * ty_l;
                let tangent_sign = if side_dot > 0.05 {
                    1.0
                } else if side_dot < -0.05 {
                    -1.0
                } else if my_pos > t_pos {
                    1.0
                } else {
                    -1.0
                };
                let tangent_mag = if in_attack_half && !is_defense {
                    norm * 1.55 + core_norm * 1.85
                } else {
                    norm * 1.15 + core_norm * 1.25
                };
                off_x += tangent_sign * tx_l * tangent_mag;
                off_y += tangent_sign * ty_l * tangent_mag;
                // ORCA 半空间法向防侵入：前场非掩护无球人距队友 < core_r 时消除朝队友的法向分量并向外推开
                if core_norm > 0.0 {
                    let radial_cushion = if in_attack_half && !is_defense {
                        core_norm * 2.10 + goal_into_mate * d_raw.min(1.6) * 0.75
                    } else {
                        core_norm * 0.45
                    };
                    off_x += rx * radial_cushion;
                    off_y += ry * radial_cushion;
                }
            } else {
                // 静止重叠或侧向过近时的温和分离
                let radial_mag = if in_attack_half && !is_defense {
                    norm * 1.25 + core_norm * 1.95 + core_norm * core_norm * 1.10
                } else {
                    norm * 0.75 + core_norm * 1.25 + core_norm * core_norm * 0.85
                };
                off_x += rx * radial_mag;
                off_y += ry * radial_mag;
            }

            // 平行推进时的确定性横向分流（Home/Away 180° 对称）
            let t_spd = libm::hypot(tb.vel_xy[0], tb.vel_xy[1]);
            if my_spd > 1.0 && t_spd > 1.0 {
                let align =
                    (my_vel[0] * tb.vel_xy[0] + my_vel[1] * tb.vel_xy[1]) / (my_spd * t_spd);
                if align > 0.55 {
                    let vx_u = my_vel[0] / my_spd;
                    let vy_u = my_vel[1] / my_spd;
                    let px_u = -vy_u;
                    let py_u = vx_u;
                    let lat_proj = dx * px_u + dy * py_u;
                    let lat_sign = if lat_proj > 0.05 {
                        1.0
                    } else if lat_proj < -0.05 {
                        -1.0
                    } else if my_pos > t_pos {
                        1.0
                    } else {
                        -1.0
                    };
                    let lat_mag = if is_defense {
                        norm * 0.75
                    } else {
                        norm * 1.15 + core_norm * 0.90
                    };
                    off_x += lat_sign * px_u * lat_mag;
                    off_y += lat_sign * py_u * lat_mag;
                }
            }
        }
    }

    // Force 2: 无球进攻队友纯侧向让出持球人高速突破走廊
    if team_idx == off_idx && !is_ball_handler && intent_kind != IntentKind::SetScreen {
        let h_slot = usize::from(belief.ball.owner_slot);
        if h_slot < 10 && h_slot / 5 == off_idx && h_slot != slot && belief.actors[h_slot].active {
            let hb = &belief.actors[h_slot];
            let h_spd = libm::hypot(hb.vel_xy[0], hb.vel_xy[1]);
            if h_spd > 0.8 || hb.signal_cue == PublicCue::AttackRim as u8 {
                let (vh_x, vh_y) = if h_spd > 0.5 {
                    (hb.vel_xy[0] / h_spd, hb.vel_xy[1] / h_spd)
                } else {
                    (libm::cos(hb.facing_rad), libm::sin(hb.facing_rad))
                };
                let ox = my_xy[0] - hb.pos_xy[0];
                let oy = my_xy[1] - hb.pos_xy[1];
                let along = ox * vh_x + oy * vh_y;
                let perp = ox * (-vh_y) + oy * vh_x;
                if (0.0..=DRIVE_CORRIDOR_LEN_M).contains(&along)
                    && libm::fabs(perp) < DRIVE_CORRIDOR_HALF_W_M
                {
                    let c_norm = ((DRIVE_CORRIDOR_HALF_W_M - libm::fabs(perp))
                        / DRIVE_CORRIDOR_HALF_W_M)
                        .clamp(0.0, 1.0);
                    let along_w = (1.0 - (along / DRIVE_CORRIDOR_LEN_M) * 0.35).clamp(0.5, 1.0);
                    let normal_side = my_xy[0] * (-vh_y) + my_xy[1] * vh_x;
                    let clear_sign = if perp > 0.05 {
                        1.0
                    } else if perp < -0.05 {
                        -1.0
                    } else if normal_side >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    let clear_mag = (1.05 + c_norm * 1.75) * along_w;
                    off_x += clear_sign * (-vh_y) * clear_mag;
                    off_y += clear_sign * vh_x * clear_mag;
                }
            }
        }
    }

    let off_mag = libm::hypot(off_x, off_y);
    if off_mag < 1.0e-4 {
        return (raw_target_xy, false);
    }
    if off_mag > MAX_OFFSET_M {
        let scale = MAX_OFFSET_M / off_mag;
        off_x *= scale;
        off_y *= scale;
    }

    // 始终保留朝向原始战术目标的步进视野（绝不归零前场意图）
    let (mut step_x, mut step_y) = if d_raw > LOCAL_HORIZON_M {
        (goal_ux * LOCAL_HORIZON_M, goal_uy * LOCAL_HORIZON_M)
    } else {
        (raw_dx, raw_dy)
    };

    // ORCA 半空间投影：仅在真实身体核心包络内滤除朝队友撞击的法向分量，保留全部切向推进分量
    if team_idx == off_idx {
        for t_pos in 0..5 {
            let t_slot = team_idx * 5 + t_pos;
            if t_slot == slot {
                continue;
            }
            let tb = &belief.actors[t_slot];
            if !tb.active {
                continue;
            }
            let dx = my_xy[0] - tb.pos_xy[0];
            let dy = my_xy[1] - tb.pos_xy[1];
            let d = libm::hypot(dx, dy);
            if d > 2.35 || (!tb.visible && tb.staleness_ticks > 8 && d > 1.85) {
                continue;
            }
            let is_screen_beneficiary =
                intent_kind == IntentKind::SetScreen && t_slot == usize::from(intent_target_slot);
            if (intent_kind == IntentKind::Cut
                && tb.action_cue == PlayerActionState::SetScreen as u8)
                || (tb.signal_cue == PublicCue::OffBallScreen as u8
                    && tb.signal_target_slot == slot as u8)
            {
                continue;
            }
            let is_coop_partner = super::chain_physics::is_coop_spacing_partner(
                intent_kind,
                intent_target_slot,
                slot,
                is_ball_handler,
                t_slot,
                tb,
            );
            let block_r = if is_coop_partner && !is_screen_beneficiary {
                // 协同配对（如持球人擦肩过掩护）：仅保留双人刚体最小无穿透包络（r_a + r_b）
                super::chain_physics::rigid_clearance_m(
                    super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M,
                    super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M,
                )
            } else if is_screen_beneficiary {
                0.78
            } else if intent_kind == IntentKind::SetScreen {
                0.88
            } else if !is_ball_handler && tb.has_ball {
                if my_xy[0] * team_attack_dir > -1.0 { 2.38 } else { HANDLER_BODY_CORE_M }
            } else if my_xy[0] * team_attack_dir > -1.0 {
                2.10
            } else {
                OFF_BODY_CORE_M
            };
            if d < block_r && d > 1.0e-4 {
                let rx = dx / d;
                let ry = dy / d;
                let tot_x = step_x + off_x;
                let tot_y = step_y + off_y;
                let inward = -(tot_x * rx + tot_y * ry);
                if inward > 0.0 {
                    step_x += rx * inward;
                    step_y += ry * inward;
                }
                if my_xy[0] * team_attack_dir > -1.0 && !is_coop_partner && intent_kind != IntentKind::SetScreen {
                    let push = (block_r - d) * 1.45;
                    step_x += rx * push;
                    step_y += ry * push;
                }
            }
        }
    }
    ([my_xy[0] + step_x + off_x, my_xy[1] + step_y + off_y], true)
}

/// 无球防守「见球见人（Ball-You-Man）」开步朝向与失视主动回头确认（Active Perception）：
/// 严格在有限视野锥物理约束下运作（零全知偷读，严格 180° 对称）：
/// - 己方对位人失视（`!visible && staleness_ticks >= 2`）时主动转头回扫对位方向/盲区半空间，根除“对着球守幽灵”；
/// - 对位人可见时朝向「球-人加权角平分线」（球与人近 180° 共线时向场内开胸站位），使球与对位人同时落在视野锥内。
fn off_ball_def_face_target(
    my_xy: [f64; 2],
    ball_xy: [f64; 2],
    man_b: Option<&crate::engine::l3_cognition::harness::BeliefSlot>,
) -> [f64; 2] {
    let Some(mb) = man_b else {
        return ball_xy;
    };
    if !mb.active {
        return ball_xy;
    }
    let bx_raw = ball_xy[0] - my_xy[0];
    let by_raw = ball_xy[1] - my_xy[1];
    let b_len = libm::hypot(bx_raw, by_raw);
    let mx_raw = mb.pos_xy[0] - my_xy[0];
    let my_raw = mb.pos_xy[1] - my_xy[1];
    let m_len = libm::hypot(mx_raw, my_raw);
    if !b_len.is_finite() || !m_len.is_finite() {
        return ball_xy;
    }

    // 1. 失视主动回头确认（POMDP Active Perception）
    if !mb.visible && mb.staleness_ticks >= 2 {
        if mb.staleness_ticks < 6 && m_len > 0.25 {
            return mb.pos_xy;
        }
        // 对位人已离开旧记忆点：先扫视侧向盲区，深失视后按 4 象限周期 360° 主动扫视（含持球侧半空间），
        // 避免永久锁死在背对前场/球的单一方向而无法重捕已快下至前场的对位人。
        if b_len > 0.15 {
            let ubx = bx_raw / b_len;
            let uby = by_raw / b_len;
            let mut px = -uby;
            let mut py = ubx;
            let ref_x = if m_len > 0.25 { mx_raw } else { -my_xy[0] };
            let ref_y = if m_len > 0.25 { my_raw } else { -my_xy[1] };
            if px * ref_x + py * ref_y < 0.0 {
                px = -px;
                py = -py;
            }
            if mb.staleness_ticks < 9 {
                return [my_xy[0] + px * 3.0, my_xy[1] + py * 3.0];
            }
            let phase = ((mb.staleness_ticks - 9) / 3) % 4;
            return match phase {
                0 => [my_xy[0] - ubx * 3.0, my_xy[1] - uby * 3.0],
                1 => [my_xy[0] + ubx * 3.0, my_xy[1] + uby * 3.0],
                2 => [my_xy[0] + px * 3.0, my_xy[1] + py * 3.0],
                _ => [my_xy[0] - px * 3.0, my_xy[1] - py * 3.0],
            };
        }
        return mb.pos_xy;
    }

    // 2. 见球见人（Ball-You-Man）开步站位：朝向球与对位人的加权角平分线
    if b_len < 0.08 {
        return if m_len >= 0.08 { mb.pos_xy } else { ball_xy };
    }
    if m_len < 0.08 {
        return ball_xy;
    }
    let ubx = bx_raw / b_len;
    let uby = by_raw / b_len;
    let umx = mx_raw / m_len;
    let umy = my_raw / m_len;
    let bis_x = 0.45 * ubx + 0.55 * umx;
    let bis_y = 0.45 * uby + 0.55 * umy;
    let bis_len = libm::hypot(bis_x, bis_y);
    if bis_len >= 0.18 {
        [
            my_xy[0] + (bis_x / bis_len) * 3.0,
            my_xy[1] + (bis_y / bis_len) * 3.0,
        ]
    } else {
        // 球与对位人近 180° 共线：法向优先朝向对位人所在半平面（确保 err_man <= 90° 且 err_ball = 90°），
        // 严格共线退化时向场内中心侧开胸站位（严格 180° 旋转对称）
        let mut px = -uby;
        let mut py = ubx;
        let dot_m = px * umx + py * umy;
        let ref_dot = if libm::fabs(dot_m) > 1.0e-4 {
            dot_m
        } else {
            px * (-my_xy[0]) + py * (-my_xy[1])
        };
        if ref_dot < 0.0 {
            px = -px;
            py = -py;
        }
        [my_xy[0] + px * 3.0, my_xy[1] + py * 3.0]
    }
}

/// L2/L3 共享持球动作合法性掩码（前置暴露给 L3 过滤，避免执行层静默否决空转）。
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::engine) struct OnBallActionLegality {
    pub in_action_recovery: bool,
    pub unplanted_catch_hold: bool,
    pub planted_catch_only_shoot_or_pass: bool,
    pub restricted_03s: bool,
}

impl SimulationEngine {
    /// 防守滑步朝目标方向的 L1 各向异性可用极速与单次反应窗可达距离 `(slide_cap, slide_reach)`。
    #[inline]
    fn def_slide_cap_and_reach(
        &self,
        team_idx: usize,
        roster: u8,
        my_xy: [f64; 2],
        tgt_xy: [f64; 2],
        face_ref_xy: [f64; 2],
        was_slide: bool,
    ) -> (f64, f64) {
        let def_snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        let my_max_spd = crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
            &self.tunables,
            def_snap,
        );
        let def_profile = crate::engine::l1_physics::physics::LocomotionProfile::from_tunables(
            &self.tunables.physics,
        )
        .for_player(def_snap);
        let dist_to_tgt = libm::hypot(tgt_xy[0] - my_xy[0], tgt_xy[1] - my_xy[1]);
        let dist_to_ref = libm::hypot(face_ref_xy[0] - my_xy[0], face_ref_xy[1] - my_xy[1]);
        let slide_cap = if dist_to_tgt > 1.0e-4 && dist_to_ref > 1.0e-4 {
            let fbx = (face_ref_xy[0] - my_xy[0]) / dist_to_ref;
            let fby = (face_ref_xy[1] - my_xy[1]) / dist_to_ref;
            let tdx = (tgt_xy[0] - my_xy[0]) / dist_to_tgt;
            let tdy = (tgt_xy[1] - my_xy[1]) / dist_to_tgt;
            let c = (tdx * fbx + tdy * fby).clamp(-1.0, 1.0);
            let w_fwd = c.max(0.0);
            let w_back = (-c).max(0.0);
            let w_lat = libm::sqrt((1.0 - c * c).max(0.0));
            let w_sum = (w_fwd + w_lat + w_back).max(1.0e-9);
            let cap_scale =
                (w_fwd + w_lat * def_profile.lateral_cap + w_back * def_profile.backward_cap)
                    / w_sum;
            my_max_spd * cap_scale
        } else {
            my_max_spd * def_profile.lateral_cap
        };
        let slide_reach = slide_cap * (if was_slide { 0.34 } else { 0.26 });
        (slide_cap, slide_reach)
    }

    /// 统一判定持球人当前拍的物理/规则动作合法性（供 L3 affordance 与 L2/Motor 执行共同消费）。
    #[inline]
    pub(in crate::engine) fn on_ball_action_legality(&self, owner_r: u8) -> OnBallActionLegality {
        if owner_r == ROSTER_IDX_NONE {
            return OnBallActionLegality::default();
        }
        let p = &self.state.players[usize::from(owner_r)];
        let in_action_recovery = p.contact_recovery_ticks >= 4
            || (p.action_timer_ds > 0
                && matches!(
                    p.action_state,
                    PlayerActionState::Pass
                        | PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                ));
        let mut unplanted_catch_hold = false;
        let mut planted_catch_only_shoot_or_pass = false;
        if !in_action_recovery
            && p.action_state == PlayerActionState::Catch
            && p.action_timer_ds > 0
        {
            let pass_age = self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick);
            let is_planted_catch = self.state.ball.last_passer_roster_idx.is_some()
                && p.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick)
                && u32::from(p.action_timer_ds).saturating_add(pass_age) >= 8;
            if is_planted_catch {
                planted_catch_only_shoot_or_pass = true;
            } else {
                unplanted_catch_hold = true;
            }
        }
        OnBallActionLegality {
            in_action_recovery,
            unplanted_catch_hold,
            planted_catch_only_shoot_or_pass,
            restricted_03s: self.state.ball.live_ball_03s_restricted,
        }
    }

    #[inline]
    fn backfill_diagnostic_execution(
        &mut self,
        slot: usize,
        applied_action: Option<&str>,
        veto_reason: Option<&str>,
    ) {
        if let Some(probe) = self.diagnostic_probe.as_mut() {
            let tick = self.state.sim_tick;
            probe.update_execution(
                tick,
                slot as u8,
                applied_action.map(str::to_string),
                veto_reason.map(str::to_string),
            );
        }
    }

    /// Pass 1（换防协调与语音唤醒）：在每槽位独立转译 `MotorCommand` 之前完成原子双向对位交换，
    /// 彻底消除 `for slot in 0..10` 内的跨槽位 `motor` 覆写与槽位顺序不对称。
    fn resolve_defensive_switches_pre_motor(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        nav_bounds: crate::physics::PlayableBounds,
    ) {
        let mut switched_def_mask: u8 = 0;
        let def_lineup = self.state.team_states[def_idx].active_lineup_slots;
        let off_lineup = self.state.team_states[off_idx].active_lineup_slots;
        for pos_idx in 0..5 {
            if def_lineup[pos_idx] == ROSTER_IDX_NONE || (switched_def_mask & (1u8 << pos_idx)) != 0
            {
                continue;
            }
            let slot = def_idx * 5 + pos_idx;
            let h_intent = self.player_harnesses[slot].intent;
            if h_intent.kind != IntentKind::SwitchAssign
                || h_intent.target_slot >= 10
                || usize::from(h_intent.target_slot) / 5 != off_idx
            {
                continue;
            }
            let target_off_pos = usize::from(h_intent.target_slot) % 5;
            let matchups_now = self.state.defense_plans[def_idx].matchups();
            let my_curr_off_pos = usize::from(matchups_now[pos_idx]).min(4);
            let pair_mask = (1u8 << my_curr_off_pos) | (1u8 << target_off_pos);
            let sim_tick = self.state.sim_tick;
            let partner_in_cooldown = matchups_now
                .iter()
                .position(|&m| usize::from(m) == target_off_pos)
                .is_some_and(|other_d| {
                    let oh = &self.player_harnesses[def_idx * 5 + other_d];
                    oh.last_switch_pair_mask == pair_mask
                        && sim_tick.saturating_sub(oh.last_switch_tick) < 25
                });
            let in_switch_cooldown = (self.player_harnesses[slot].last_switch_pair_mask
                == pair_mask
                && sim_tick.saturating_sub(self.player_harnesses[slot].last_switch_tick) < 25)
                || partner_in_cooldown;
            if in_switch_cooldown {
                // 同一次挡拆已换防且仍在 2.5s 幂等窗口内，终止重复换防意图并同步刷新原对位坐标
                let my_curr_off_slot = (off_idx * 5 + my_curr_off_pos) as u8;
                let init_h = &mut self.player_harnesses[slot];
                init_h.intent.kind = if init_h.belief.ball.owner_slot == my_curr_off_slot {
                    IntentKind::GuardBall
                } else {
                    IntentKind::DenyPass
                };
                init_h.intent.target_slot = my_curr_off_slot;
                init_h.intent.commit_ticks = 0;
                init_h.intent.elapsed_ticks = 0;
                init_h.intent.action_engaged = false;
                init_h.next_decision_tick = sim_tick;
                let curr_off_b = init_h.belief.actors[usize::from(my_curr_off_slot)];
                if curr_off_b.active {
                    let (ctx_x, ctx_y) =
                        nav_bounds.clamp(curr_off_b.pos_xy[0], curr_off_b.pos_xy[1]);
                    init_h.intent.target_xy = [ctx_x, ctx_y];
                }
                continue;
            }
            let swap_info = self.state.defense_plans[def_idx].try_switch_matchup(
                pos_idx,
                target_off_pos,
                switched_def_mask,
                def_lineup,
                off_lineup,
            );
            if let Some((other_def, other_new_off_pos)) = swap_info {
                switched_def_mask |= (1u8 << pos_idx) | (1u8 << other_def);
                let other_slot = def_idx * 5 + other_def;
                let other_new_off_slot = (off_idx * 5 + other_new_off_pos) as u8;
                // 同步更新发起方与被动方双方的换防冷却与接管意图，杜绝跨拍反复换回（ping-pong）
                let obs_owner = self.player_harnesses[slot].belief.ball.owner_slot;
                let is_offball_pre_switch = self.coach_intents[def_idx].pre_switch_enabled
                    && usize::from(obs_owner) < 10
                    && usize::from(obs_owner) / 5 == off_idx
                    && obs_owner != h_intent.target_slot
                    && obs_owner != other_new_off_slot
                    && {
                        let hb = self.player_harnesses[slot].belief.actors[usize::from(obs_owner)];
                        hb.active
                            && hb.signal_cue == crate::PublicCue::CallScreen as u8
                            && hb.signal_target_slot == h_intent.target_slot
                    };
                let init_h = &mut self.player_harnesses[slot];
                init_h.last_switch_pair_mask = pair_mask;
                init_h.last_switch_tick = sim_tick;
                if is_offball_pre_switch {
                    init_h.pre_switch_committed = true;
                }
                init_h.next_decision_tick = sim_tick;
                init_h.intent.kind = if init_h.belief.ball.owner_slot == h_intent.target_slot {
                    IntentKind::GuardBall
                } else {
                    IntentKind::DenyPass
                };
                init_h.intent.commit_ticks = 3;
                init_h.intent.elapsed_ticks = 0;
                init_h.intent.action_engaged = false;
                let init_off_b = init_h.belief.actors[usize::from(h_intent.target_slot)];
                if init_off_b.active {
                    let (ntx, nty) = nav_bounds.clamp(init_off_b.pos_xy[0], init_off_b.pos_xy[1]);
                    init_h.intent.target_xy = [ntx, nty];
                }

                let other_h = &mut self.player_harnesses[other_slot];
                other_h.last_switch_pair_mask = pair_mask;
                other_h.last_switch_tick = sim_tick;
                if is_offball_pre_switch {
                    other_h.pre_switch_committed = true;
                }
                other_h.next_decision_tick = sim_tick;
                // 严格依据被动换防人自身 WorldBelief 判定接管持球人还是无球人（零上帝视角偷读）
                other_h.intent.kind = if other_h.belief.ball.owner_slot == other_new_off_slot {
                    IntentKind::GuardBall
                } else {
                    IntentKind::DenyPass
                };
                other_h.intent.commit_ticks = 0;
                other_h.intent.elapsed_ticks = 0;
                other_h.intent.target_slot = other_new_off_slot;
                other_h.intent.action_engaged = false;
                let new_off_b = other_h.belief.actors[usize::from(other_new_off_slot)];
                if new_off_b.active {
                    let (new_tx, new_ty) =
                        nav_bounds.clamp(new_off_b.pos_xy[0], new_off_b.pos_xy[1]);
                    other_h.intent.target_xy = [new_tx, new_ty];
                }
            }
        }
    }

    /// 将全部 10 名球员的 `ActiveIntent` 转译为单一 `MotorCommand`（供 L1 kinematics 直接消费）。
    pub(in crate::engine) fn translate_all_intents_to_motor(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let nav_bounds = self
            .geom
            .inbounds_nav_bounds_xy(feasibility::NAV_MARGIN_X_M, feasibility::NAV_MARGIN_Y_M);
        // Pass 1：先原子协调全部换防对位，确保 Pass 2 每名球员严格只转译自己的 intent -> motor
        self.resolve_defensive_switches_pre_motor(off_idx, def_idx, nav_bounds);

        for slot in 0..10 {
            let team_idx = slot / 5;
            let pos_idx = slot % 5;
            let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
            if roster == ROSTER_IDX_NONE {
                self.player_harnesses[slot].motor = MotorCommand::default();
                continue;
            }
            let h = self.player_harnesses[slot];
            if self.player_has_pending_shot(roster)
                || self.state.players[usize::from(roster)].shot_windup_ticks > 0
            {
                let p = &self.state.players[usize::from(roster)];
                self.player_harnesses[slot].motor = MotorCommand {
                    target_xy: [p.x_m, p.y_m],
                    speed_mode: SpeedMode::HoldGround,
                    facing_rad: p.facing_rad,
                    active: true,
                    action_override: None,
                    holding_screen: false,
                    crash_board: false,
                    avoidance_exempt: false,
                };
                if h.intent.kind == IntentKind::Shoot {
                    self.backfill_diagnostic_execution(slot, Some("shoot"), None);
                } else {
                    self.backfill_diagnostic_execution(slot, None, Some("pending_shot_windup"));
                }
                continue;
            }
            let my_xy = h.belief.actors[slot].pos_xy;
            let ball_xy = h.belief.ball.pos_xy;
            let is_ball_handler =
                team_idx == off_idx && self.state.ball.owner_slot == Some(slot as u8);
            let is_meet_pass = team_idx == off_idx
                && !is_ball_handler
                && h.belief.ball.in_flight
                && !h.belief.ball.is_shot
                && h.intent.kind == IntentKind::Relocate
                && h.intent.target_slot == slot as u8;
            let paint_exit_urgent = self.state.players[usize::from(roster)].paint_timer_ds >= 15
                && ((team_idx == off_idx
                    && self.geom.is_in_paint(my_xy[0], my_xy[1], attack_dir, 0.0))
                    || (team_idx != off_idx
                        && h.intent.kind == IntentKind::StuntRecover
                        && h.intent.target_slot == 0xFF));
            let out_or_edge_reentry = libm::fabs(my_xy[0]) > self.geom.half_length_m - 0.15
                || libm::fabs(my_xy[1]) > self.geom.half_width_m - 0.15;
            let avoidance_exempt = is_meet_pass || paint_exit_urgent || out_or_edge_reentry;
            let raw_dist_to_tgt = libm::hypot(
                h.intent.target_xy[0] - my_xy[0],
                h.intent.target_xy[1] - my_xy[1],
            );
            let holding_screen_pre = h.intent.kind == IntentKind::SetScreen
                && (raw_dist_to_tgt <= 2.00 || (h.motor.holding_screen && raw_dist_to_tgt <= 2.40));
            let is_rebound_scramble = self.state.game_phase == GamePhase::ReboundScramble;
            let team_attack_dir = if team_idx == off_idx {
                attack_dir
            } else {
                -attack_dir
            };
            let max_decel = {
                let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                crate::world_physics::ground_decel_mps2(
                    snap.attributes[AttrIdx::Acceleration],
                    snap.physical.weight_kg,
                )
            };
            let (mut pot_target_xy, pot_perturbed) = apply_local_potential_field(
                &h.belief,
                slot,
                team_idx,
                off_idx,
                h.intent.kind,
                h.intent.target_slot,
                team_attack_dir,
                is_ball_handler,
                avoidance_exempt || self.state.players[usize::from(roster)].oob_reentry_pending || self.geom.is_out_of_bounds(my_xy[0], my_xy[1]),
                holding_screen_pre,
                is_rebound_scramble,
                max_decel,
                h.intent.target_xy,
            );
            // 球场边线/底线刚性壁约束：当避让向量指向临近界外时，将向外分量投影为沿边线切向滑行，避免把球员推出界外
            if pot_perturbed {
                let lim_x = self.geom.half_length_m - feasibility::NAV_MARGIN_X_M;
                let lim_y = self.geom.half_width_m - feasibility::NAV_MARGIN_Y_M;
                let mut pdx = pot_target_xy[0] - my_xy[0];
                let mut pdy = pot_target_xy[1] - my_xy[1];
                let sym_inward = |coord: f64| -> f64 {
                    if coord > 1.0e-6 {
                        -1.0
                    } else if coord < -1.0e-6 {
                        1.0
                    } else {
                        -team_attack_dir
                    }
                };
                if pot_target_xy[0] > lim_x && pdx > 0.0 {
                    let excess = pot_target_xy[0] - lim_x;
                    pot_target_xy[0] = lim_x;
                    let ty_sgn = if pdy.abs() > 1.0e-3 {
                        pdy.signum()
                    } else {
                        sym_inward(my_xy[1])
                    };
                    pdy += ty_sgn * excess;
                    pot_target_xy[1] = (my_xy[1] + pdy).clamp(-lim_y, lim_y);
                    pdx = pot_target_xy[0] - my_xy[0];
                } else if pot_target_xy[0] < -lim_x && pdx < 0.0 {
                    let excess = -lim_x - pot_target_xy[0];
                    pot_target_xy[0] = -lim_x;
                    let ty_sgn = if pdy.abs() > 1.0e-3 {
                        pdy.signum()
                    } else {
                        sym_inward(my_xy[1])
                    };
                    pdy += ty_sgn * excess;
                    pot_target_xy[1] = (my_xy[1] + pdy).clamp(-lim_y, lim_y);
                    pdx = pot_target_xy[0] - my_xy[0];
                }
                if pot_target_xy[1] > lim_y && pdy > 0.0 {
                    let excess = pot_target_xy[1] - lim_y;
                    pot_target_xy[1] = lim_y;
                    let tx_sgn = if pdx.abs() > 1.0e-3 {
                        pdx.signum()
                    } else {
                        sym_inward(my_xy[0])
                    };
                    pot_target_xy[0] = (my_xy[0] + pdx + tx_sgn * excess).clamp(-lim_x, lim_x);
                } else if pot_target_xy[1] < -lim_y && pdy < 0.0 {
                    let excess = -lim_y - pot_target_xy[1];
                    pot_target_xy[1] = -lim_y;
                    let tx_sgn = if pdx.abs() > 1.0e-3 {
                        pdx.signum()
                    } else {
                        sym_inward(my_xy[0])
                    };
                    pot_target_xy[0] = (my_xy[0] + pdx + tx_sgn * excess).clamp(-lim_x, lim_x);
                }
            }
            let ([tx, ty], nav_clamped) = {
                let p = &self.state.players[usize::from(roster)];
                feasibility::project_nav_target(
                    &self.geom,
                    [p.x_m, p.y_m],
                    [p.vx_m_s, p.vy_m_s],
                    pot_target_xy,
                    max_decel,
                    feasibility::NAV_MARGIN_X_M,
                    feasibility::NAV_MARGIN_Y_M,
                )
            };
            let dist_to_tgt = libm::hypot(tx - my_xy[0], ty - my_xy[1]);


            let is_unplanted_catch_handler =
                team_idx == off_idx && self.state.ball.owner_slot == Some(slot as u8) && {
                    let hp = &self.state.players[usize::from(roster)];
                    if hp.action_state == PlayerActionState::Catch && hp.action_timer_ds > 0 {
                        let pass_age = self
                            .state
                            .sim_tick
                            .saturating_sub(self.state.ball.last_pass_completed_tick);
                        let is_planted = self.state.ball.last_passer_roster_idx.is_some()
                            && hp.footwork.gather_tick
                                == Some(self.state.ball.last_pass_completed_tick)
                            && u32::from(hp.action_timer_ds).saturating_add(pass_age) >= 8;
                        !is_planted
                    } else {
                        false
                    }
                };
            let handler_paint_exit_urgent = team_idx == off_idx
                && self.state.ball.owner_slot == Some(slot as u8)
                && self.state.players[usize::from(roster)].paint_timer_ds >= 15
                && self.geom.is_in_paint(my_xy[0], my_xy[1], attack_dir, 0.0);
            let is_unplanted_catch_handler =
                is_unplanted_catch_handler && !handler_paint_exit_urgent;
            let needs_oob_reentry = self.state.players[usize::from(roster)].oob_reentry_pending
                || self.geom.is_out_of_bounds(my_xy[0], my_xy[1]);
            let (tx, ty) = if is_unplanted_catch_handler {
                let hp = &self.state.players[usize::from(roster)];
                nav_bounds.clamp(my_xy[0] + hp.vx_m_s * 0.25, my_xy[1] + hp.vy_m_s * 0.25)
            } else {
                (tx, ty)
            };
            let (speed_mode, action_override, holding_screen, facing_target) =
                if is_unplanted_catch_handler {
                    (SpeedMode::Jog, None, false, [rim_xy.0, rim_xy.1])
                } else if needs_oob_reentry {
                    (SpeedMode::Sprint, Some(PlayerActionState::Sprint), false, [tx, ty])
                } else {
                    match h.intent.kind {
                        // --- 持球 ---
                        IntentKind::Shoot => {
                            (SpeedMode::HoldGround, None, false, [rim_xy.0, rim_xy.1])
                        }
                        IntentKind::Drive => {
                            let x_prog = my_xy[0] * attack_dir;
                            let in_backcourt = x_prog <= 0.65;
                            let in_bringup_approach = x_prog <= 3.6;
                            let mut def_ahead = 0u8;
                            let mut nearest_bc_def = f64::INFINITY;
                            if in_bringup_approach {
                                let opp_team = 1 - team_idx;
                                for d_pos in 0..5 {
                                    let ds = &h.belief.actors[opp_team * 5 + d_pos];
                                    if !ds.active {
                                        continue;
                                    }
                                    if (ds.pos_xy[0] - my_xy[0]) * attack_dir > -1.0 {
                                        def_ahead += 1;
                                    }
                                    let d = libm::hypot(
                                        ds.pos_xy[0] - my_xy[0],
                                        ds.pos_xy[1] - my_xy[1],
                                    );
                                    if d < nearest_bc_def {
                                        nearest_bc_def = d;
                                    }
                                }
                            }
                            let in_transition = self.state.transition_window_ds[team_idx] > 0;
                            let set_halfcourt_wall = !in_backcourt
                                && in_bringup_approach
                                && def_ahead >= 4
                                && nearest_bc_def > 2.4
                                && self.state.shot_clock_ds.unwrap_or(240) >= 150;
                            let routine_bringup = self.state.backcourt_8s_timer_ds < 36
                                && ((in_backcourt
                                    && def_ahead >= 3
                                    && nearest_bc_def > 2.2
                                    && self.state.backcourt_8s_timer_ds < 32)
                                    || (!in_transition
                                        && ((in_backcourt && def_ahead >= 2 && nearest_bc_def > 2.2)
                                            || (in_bringup_approach
                                                && def_ahead >= 3
                                                && nearest_bc_def > 2.4
                                                && self.state.shot_clock_ds.unwrap_or(240) >= 150)))
                                    || set_halfcourt_wall);
                            if routine_bringup {
                                (SpeedMode::Jog, None, false, [tx, ty])
                            } else {
                                (
                                    SpeedMode::Sprint,
                                    Some(PlayerActionState::Drive),
                                    false,
                                    [tx, ty],
                                )
                            }
                        }
                        IntentKind::PostUp => (
                            SpeedMode::Jog,
                            Some(PlayerActionState::PostBackdown),
                            false,
                            [rim_xy.0, rim_xy.1],
                        ),
                        IntentKind::Pass | IntentKind::CallScreen | IntentKind::Hold => {
                            let is_gathered = self.state.players[usize::from(roster)]
                                .footwork
                                .dribble_status
                                == DribbleStatus::Gathered;
                            (
                                if is_gathered || dist_to_tgt <= 0.35 {
                                    SpeedMode::HoldGround
                                } else {
                                    SpeedMode::Jog
                                },
                                None,
                                false,
                                [rim_xy.0, rim_xy.1],
                            )
                        }

                        // --- 无球 ---
                        IntentKind::Cut => (
                            SpeedMode::Sprint,
                            Some(PlayerActionState::Sprint),
                            false,
                            [tx, ty],
                        ),
                        IntentKind::PopOut | IntentKind::Relocate => {
                            // 物理制动距离与回合紧迫度驱动：减速停稳完全交由 L1 连续到达包络承担
                            let p_ref = &self.state.players[usize::from(roster)];
                            let p_burst = p_ref.burst_energy;
                            let sc_urgent = self.state.shot_clock_ds.is_some_and(|s| s <= 70);
                            let paint_urgent = p_ref.paint_timer_ds >= 15;
                            let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                            let a_max = crate::world_physics::ground_accel_mps2(
                                snap.attributes[AttrIdx::Acceleration],
                                snap.physical.weight_kg,
                            );
                            let v_jog =
                                crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                                    &self.tunables,
                                    snap,
                                ) * SpeedMode::Jog.tempo_scale();
                            // 超出慢跑 0.8s 覆盖距离且体能允许，或处于进攻时间/三秒紧迫状态时全速跑位
                            // （不再因轻微物理避让扰动强制切入全速冲刺，避免边线/底角冲刺过冲与无谓体力消耗）
                            let use_sprint = paint_urgent
                                || (sc_urgent && dist_to_tgt > 0.50)
                                || (p_burst > 30.0
                                    && dist_to_tgt > v_jog * 0.8 + (v_jog * v_jog) / (2.0 * a_max));
                            (
                                if use_sprint {
                                    SpeedMode::Sprint
                                } else if dist_to_tgt > 0.30 {
                                    SpeedMode::Jog
                                } else {
                                    SpeedMode::HoldGround
                                },
                                None,
                                false,
                                if use_sprint { [tx, ty] } else { ball_xy },
                            )
                        }
                        IntentKind::SetScreen => {
                            let sp_ref = &self.state.players[usize::from(roster)];
                            let sp_snap = &self.teams[team_idx].players[usize::from(roster) % 15];
                            let cur_spd = libm::hypot(sp_ref.vx_m_s, sp_ref.vy_m_s);
                            const MIN_BRAKE_DECEL_MPS2: f64 = 2.5;
                            let a_decel = crate::world_physics::ground_decel_mps2(
                                sp_snap.attributes[AttrIdx::Acceleration],
                                sp_snap.physical.weight_kg,
                            )
                            .max(MIN_BRAKE_DECEL_MPS2);
                            // 物理第一性原理：由球员真实减速度推导牛顿制动距离 d_brake，由 L1 掩护肩宽推导接触包络
                            let d_brake = (cur_spd * cur_spd) / (2.0 * a_decel) + cur_spd * 0.1;
                            let scr_half_w = sp_snap.physical.screen_half_width_m();
                            let raw_scr_dist = libm::hypot(
                                h.intent.target_xy[0] - my_xy[0],
                                h.intent.target_xy[1] - my_xy[1],
                            );
                            let tgt_xy = if usize::from(h.intent.target_slot) < 10
                                && h.belief.actors[usize::from(h.intent.target_slot)].active
                            {
                                h.belief.actors[usize::from(h.intent.target_slot)].pos_xy
                            } else {
                                ball_xy
                            };
                            let opp_team = 1 - team_idx;
                            let mut chase_xy = ball_xy;
                            let mut best_d = f64::INFINITY;
                            let mut chase_half_w =
                                super::chain_physics::DEFAULT_BODY_HALF_WIDTH_M;
                            let mut chase_roster: Option<u8> = None;
                            for d_pos in 0..5 {
                                let ds = &h.belief.actors[opp_team * 5 + d_pos];
                                if !ds.active {
                                    continue;
                                }
                                let d = libm::hypot(
                                    ds.pos_xy[0] - tgt_xy[0],
                                    ds.pos_xy[1] - tgt_xy[1],
                                );
                                if d < best_d {
                                    best_d = d;
                                    chase_xy = ds.pos_xy;
                                    let dr = self.state.team_states[opp_team].active_lineup_slots[d_pos];
                                    if dr != ROSTER_IDX_NONE {
                                        chase_roster = Some(dr);
                                        chase_half_w = self.teams[opp_team].players
                                            [usize::from(dr) % 15]
                                            .physical
                                            .shoulder_half_width_m();
                                    }
                                }
                            }
                            let contact_span = scr_half_w + chase_half_w;
                            let default_speed_mps =
                                self.tunables.physics.max_offball_speed_min_max_m_s[0];
                            let handler_v_max = if usize::from(h.intent.target_slot) < 10 {
                                let tr = self.state.team_states[team_idx].active_lineup_slots
                                    [usize::from(h.intent.target_slot) % 5];
                                if tr != ROSTER_IDX_NONE {
                                    let t_snap =
                                        &self.teams[team_idx].players[usize::from(tr) % 15];
                                    if self.state.ball.owner_slot == Some(h.intent.target_slot) {
                                        crate::engine::l1_physics::kinematics::player_max_drive_speed_mps(
                                            &self.tunables,
                                            t_snap,
                                        )
                                    } else {
                                        crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                                            &self.tunables,
                                            t_snap,
                                        )
                                    }
                                } else {
                                    default_speed_mps
                                }
                            } else {
                                default_speed_mps
                            };
                            let def_v_max = chase_roster
                                .map(|dr| {
                                    crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                                        &self.tunables,
                                        &self.teams[opp_team].players[usize::from(dr) % 15],
                                    )
                                })
                                .unwrap_or(default_speed_mps);
                            let scr_eval = super::chain_physics::eval_screen_geometry(
                                tgt_xy,
                                handler_v_max,
                                if best_d.is_finite() { Some(chase_xy) } else { None },
                                def_v_max,
                                my_xy,
                                contact_span,
                                rim_xy,
                                h.motor.holding_screen,
                            );
                                                        let def_in_screen_reach = scr_eval.can_plant;
                            let screen_face_xy = if best_d.is_finite() {
                                chase_xy
                            } else {
                                [rim_xy.0, rim_xy.1]
                            };
                            // 第一性原理落位包络：尚未立定时必须真正抵达防守人髋侧锚点（一步半径）或进入刚体接触包络，
                            // 杜绝提前 0.8~1.0m 远停下架“空气掩护”；已立定后保持较大滞回半径，防止微移触发移动掩护违例。
                            let dist_to_chase = if best_d.is_finite() {
                                libm::hypot(chase_xy[0] - my_xy[0], chase_xy[1] - my_xy[1])
                            } else {
                                f64::INFINITY
                            };
                            let plant_r = if h.motor.holding_screen {
                                contact_span
                            } else {
                                scr_half_w * 0.75
                            };
                            let v_plant =
                                crate::engine::l1_physics::screens::SCREEN_PLANTED_MAX_SPEED_M_S;
                            let rem_to_plant = (raw_scr_dist - plant_r).max(0.0);
                            let d_brake_to_plant =
                                (cur_spd * cur_spd - v_plant * v_plant).max(0.0) / (2.0 * a_decel);
                            let at_hip_contact =
                                def_in_screen_reach && dist_to_chase <= contact_span + cur_spd * 0.1;
                            let at_anchor = raw_scr_dist <= plant_r || at_hip_contact;
                            if at_anchor {
                                // 物理约束：抵达锚点立即急停立定，仅在追防人处于掩护接触包络且速度 <= SCREEN_PLANTED_MAX_SPEED_M_S 时架设掩护姿态
                                let planted_stance = def_in_screen_reach && ((h.motor.holding_screen && !self.moving_screen_attempt[slot]) || cur_spd <= v_plant);
                                (
                                    SpeedMode::HoldGround,
                                    if planted_stance {
                                        Some(PlayerActionState::SetScreen)
                                    } else {
                                        None
                                    },
                                    planted_stance,
                                    screen_face_xy,
                                )
                            } else if cur_spd > v_plant
                                && rem_to_plant <= d_brake_to_plant + cur_spd * 0.10
                            {
                                // 精确牛顿制动包络：锚点外将速度压至 1-tick 制动可立定速度 v_entry，既不提前龟速也不高速冲过掩护点
                                (
                                    SpeedMode::HoldGround,
                                    None,
                                    false,
                                    screen_face_xy,
                                )
                            } else if raw_scr_dist <= d_brake + plant_r {
                                (
                                    SpeedMode::Jog,
                                    Some(PlayerActionState::Jog),
                                    false,
                                    [tx, ty],
                                )
                            } else {
                                (
                                    SpeedMode::Sprint,
                                    Some(PlayerActionState::Sprint),
                                    false,
                                    [tx, ty],
                                )
                            }
                        }
                        IntentKind::CrashBoard => (
                            SpeedMode::Sprint,
                            Some(PlayerActionState::Sprint),
                            false,
                            [rim_xy.0, rim_xy.1],
                        ),
                        IntentKind::TransitionBack => {
                            // 退防：落后于球或尚未到达落位制动区时全速冲刺，到位后由 L1 连续到达包络自然减速
                            let my_d_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
                            let ball_d_rim =
                                libm::hypot(rim_xy.0 - ball_xy[0], rim_xy.1 - ball_xy[1]);
                            let behind_ball = my_d_rim > ball_d_rim - 1.0;
                            let need_sprint = behind_ball || dist_to_tgt > 1.20;
                            (
                                if need_sprint {
                                    SpeedMode::Sprint
                                } else if dist_to_tgt > 0.35 {
                                    SpeedMode::Jog
                                } else {
                                    SpeedMode::HoldGround
                                },
                                if need_sprint {
                                    Some(PlayerActionState::Sprint)
                                } else if dist_to_tgt > 0.35 {
                                    Some(PlayerActionState::Jog)
                                } else {
                                    None
                                },
                                false,
                                [tx, ty],
                            )
                        }
                        IntentKind::HoldSpace => {
                            if self.geom.is_out_of_bounds(my_xy[0], my_xy[1]) {
                                (SpeedMode::Sprint, None, false, [tx, ty])

                            } else if pot_perturbed && dist_to_tgt > 0.45 {
                                (SpeedMode::Sprint, None, false, [tx, ty])
                            } else if pot_perturbed && dist_to_tgt > 0.20 {
                                (SpeedMode::Jog, None, false, ball_xy)
                            } else {
                                // 稳脚待投：零伪摆动！
                                (
                                    SpeedMode::HoldGround,
                                    Some(PlayerActionState::Idle),
                                    false,
                                    ball_xy,
                                )
                            }
                        }

                        // --- 防守 ---
                        IntentKind::GuardBall | IntentKind::DenyPass => {
                            let ball_dist_rim =
                                libm::hypot(rim_xy.0 - ball_xy[0], rim_xy.1 - ball_xy[1]);
                            let was_slide = self.state.players[usize::from(roster)].action_state
                                == PlayerActionState::DefSlide;
                            let (use_sprint, open_hip_to_target) = if h.intent.kind
                                == IntentKind::GuardBall
                            {
                                // 可达性驱动的 1v1 转髋控制律：
                                // 比较「面向持球人时的 L1 各向异性可用极速」与「持球人当前向篮筐的推进速度」，
                                // 面向持球人能守住拦截点时保持 DefSlide（维持视野与 LGP）；
                                // 一旦倒车/滑步包络追不上持球人推进速度或已失身位，立即转髋朝目标点全速冲刺。
                                let d_to_ball =
                                    libm::hypot(ball_xy[0] - my_xy[0], ball_xy[1] - my_xy[1]);
                                let my_dist_rim =
                                    libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
                                let rim_margin = ball_dist_rim - my_dist_rim;
                                let beaten_to_rim =
                                    rim_margin < (if was_slide { -0.10 } else { 0.05 });
                                let (slide_cap_toward_tgt, slide_reach) = self
                                    .def_slide_cap_and_reach(
                                        team_idx,
                                        roster,
                                        my_xy,
                                        [tx, ty],
                                        ball_xy,
                                        was_slide,
                                    );
                                let handler_advance_spd = if usize::from(h.intent.target_slot) < 10
                                {
                                    let hb = &h.belief.actors[usize::from(h.intent.target_slot)];
                                    let to_rim_len = ball_dist_rim.max(0.2);
                                    let urx = (rim_xy.0 - ball_xy[0]) / to_rim_len;
                                    let ury = (rim_xy.1 - ball_xy[1]) / to_rim_len;
                                    (hb.vel_xy[0] * urx + hb.vel_xy[1] * ury).max(0.0)
                                } else {
                                    0.0
                                };
                                // 倒车/滑步包络无法覆盖持球人推进速度或目标超出滑步可达区（带小幅迟滞防抖）
                                let outpaced_in_slide = dist_to_tgt > 0.35
                                    && handler_advance_spd
                                        > slide_cap_toward_tgt
                                            * (if was_slide { 0.92 } else { 0.82 });
                                let sprint = beaten_to_rim
                                    || outpaced_in_slide
                                    || dist_to_tgt > slide_reach
                                    || d_to_ball > slide_reach + 0.50
                                    || self.state.team_states[team_idx].intentional_foul_mode;
                                let open_hip = sprint && dist_to_tgt > 0.35;
                                (sprint, open_hip)
                            } else {
                                // DenyPass 可达性转髋律：统一复用 def_slide_cap_and_reach
                                let (_, slide_reach) = self.def_slide_cap_and_reach(
                                    team_idx,
                                    roster,
                                    my_xy,
                                    [tx, ty],
                                    ball_xy,
                                    was_slide,
                                );
                                let my_dist_rim =
                                    libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
                                let bc_chase = ball_dist_rim > self.geom.half_length_m
                                    && (my_dist_rim > ball_dist_rim - 1.0
                                        || dist_to_tgt > slide_reach);
                                let sprint = dist_to_tgt > slide_reach
                                    || bc_chase
                                    || self.state.team_states[team_idx].intentional_foul_mode;
                                (sprint, sprint && dist_to_tgt > 0.50)
                            };
                            let face_tgt = if h.intent.kind == IntentKind::DenyPass {
                                let man_b = if h.intent.target_slot < 10 {
                                    Some(&h.belief.actors[usize::from(h.intent.target_slot)])
                                } else {
                                    None
                                };
                                let lost_man = man_b.is_some_and(|mb| {
                                    mb.active && !mb.visible && mb.staleness_ticks >= 2
                                });
                                if !lost_man && open_hip_to_target {
                                    [tx, ty]
                                } else {
                                    off_ball_def_face_target(my_xy, ball_xy, man_b)
                                }
                            } else if open_hip_to_target {
                                [tx, ty]
                            } else {
                                ball_xy
                            };
                            (
                                if use_sprint {
                                    SpeedMode::Sprint
                                } else if dist_to_tgt > 0.20 {
                                    SpeedMode::DefSlide
                                } else {
                                    SpeedMode::HoldGround
                                },
                                Some(if use_sprint {
                                    PlayerActionState::Sprint
                                } else {
                                    PlayerActionState::DefSlide
                                }),
                                false,
                                face_tgt,
                            )
                        }
                        IntentKind::ContestShot | IntentKind::RotateCloseout => (
                            SpeedMode::Closeout,
                            Some(PlayerActionState::Closeout),
                            false,
                            [tx, ty],
                        ),
                        IntentKind::HelpRim | IntentKind::StuntRecover => {
                            // 协防轮转与退防补位同样遵循可达性转髋律：
                            // 超出滑步单拍/制动可达区时果断转髋全速冲刺，到位附近自然切回盯球/见球见人滑步。
                            let was_slide = self.state.players[usize::from(roster)].action_state
                                == PlayerActionState::DefSlide;
                            let (_, slide_reach) = self.def_slide_cap_and_reach(
                                team_idx,
                                roster,
                                my_xy,
                                [tx, ty],
                                ball_xy,
                                was_slide,
                            );
                            let paint_tap_out_urgent = h.intent.kind == IntentKind::StuntRecover
                                && h.intent.target_slot == 0xFF
                                && self.state.players[usize::from(roster)].paint_timer_ds >= 15;
                            let need_sprint = dist_to_tgt > slide_reach || paint_tap_out_urgent;
                            let square_face = if h.intent.kind == IntentKind::StuntRecover
                                && h.intent.target_slot < 10
                            {
                                off_ball_def_face_target(
                                    my_xy,
                                    ball_xy,
                                    Some(&h.belief.actors[usize::from(h.intent.target_slot)]),
                                )
                            } else {
                                ball_xy
                            };
                            (
                                if need_sprint {
                                    SpeedMode::Sprint
                                } else if dist_to_tgt > 0.20 {
                                    SpeedMode::DefSlide
                                } else {
                                    SpeedMode::HoldGround
                                },
                                Some(if need_sprint {
                                    PlayerActionState::Sprint
                                } else {
                                    PlayerActionState::DefSlide
                                }),
                                false,
                                if need_sprint { [tx, ty] } else { square_face },
                            )
                        }
                        IntentKind::FightOverScreen | IntentKind::GoUnderScreen => {
                            // 挤过掩护近身时主动收肩（朝向与掩护人法线平行），用较薄胸背面对掩护人穿越窄缝
                            let mut nav_face = ball_xy;
                            if h.intent.kind == IntentKind::FightOverScreen {
                                let opp_team = 1 - team_idx;
                                let mut nearest_scr: Option<[f64; 2]> = None;
                                let mut nearest_d = 1.65_f64;
                                for o_pos in 0..5 {
                                    let os = &h.belief.actors[opp_team * 5 + o_pos];
                                    if !os.active
                                        || os.action_cue != PlayerActionState::SetScreen as u8
                                    {
                                        continue;
                                    }
                                    let d = libm::hypot(
                                        os.pos_xy[0] - my_xy[0],
                                        os.pos_xy[1] - my_xy[1],
                                    );
                                    if d < nearest_d {
                                        nearest_d = d;
                                        nearest_scr = Some(os.pos_xy);
                                    }
                                }
                                if let Some(sxy) = nearest_scr {
                                    // Orient facing parallel to defender->screener normal (ux, uy) so
                                    // the thin chest-to-back axis (front_half_m) faces the screener
                                    // and shoulders align with the squeeze tangent.
                                    let sx = sxy[0] - my_xy[0];
                                    let sy = sxy[1] - my_xy[1];
                                    let slen = libm::hypot(sx, sy).max(1.0e-4);
                                    let (ux, uy) = (sx / slen, sy / slen);
                                    let to_bx = ball_xy[0] - my_xy[0];
                                    let to_by = ball_xy[1] - my_xy[1];
                                    let dot_b = ux * to_bx + uy * to_by;
                                    let sign = if dot_b.abs() >= 0.15 {
                                        if dot_b > 0.0 {
                                            1.0
                                        } else {
                                            -1.0
                                        }
                                    } else {
                                        let cur_f =
                                            self.state.players[usize::from(roster)].facing_rad;
                                        if ux * libm::cos(cur_f) + uy * libm::sin(cur_f) >= 0.0 {
                                            1.0
                                        } else {
                                            -1.0
                                        }
                                    };
                                    nav_face =
                                        [my_xy[0] + ux * sign * 2.0, my_xy[1] + uy * sign * 2.0];
                                }
                            }
                            (
                                SpeedMode::Sprint,
                                Some(PlayerActionState::NavScreen),
                                false,
                                nav_face,
                            )
                        }
                        IntentKind::SwitchAssign => (
                            SpeedMode::DefSlide,
                            Some(PlayerActionState::DefSlide),
                            false,
                            [tx, ty],
                        ),
                        IntentKind::BoxOut => {
                            let opp_xy = if usize::from(h.intent.target_slot) < 10
                                && h.belief.actors[usize::from(h.intent.target_slot)].active
                            {
                                h.belief.actors[usize::from(h.intent.target_slot)].pos_xy
                            } else {
                                [rim_xy.0, rim_xy.1]
                            };
                            (
                                SpeedMode::DefSlide,
                                Some(PlayerActionState::BoxOut),
                                false,
                                opp_xy,
                            )
                        }
                    }
                };

            // 若无球球员在活球/投篮飞行/篮板争抢期间因惯性冲出界外，垂直最短路径全速回场（豁免避让以防被场边球员挡在界外）
            let oob_live_reentry = matches!(
                self.state.game_phase,
                GamePhase::LiveBall | GamePhase::ShotInFlight | GamePhase::ReboundScramble
            ) && self.state.ball.owner_slot != Some(slot as u8)
                && !is_unplanted_catch_handler
                && needs_oob_reentry;
            let (tx, ty, speed_mode, action_override, holding_screen, facing_target) =
                if oob_live_reentry {
                    let (rx, ry) = crate::engine::physics::NavigationVelocity::reentry_target(
                        &self.geom,
                        &self.state.players[usize::from(roster)],
                    )
                    .unwrap_or_else(|| nav_bounds.clamp(my_xy[0], my_xy[1]));
                    (
                        rx,
                        ry,
                        SpeedMode::Sprint,
                        Some(PlayerActionState::Sprint),
                        false,
                        [rx, ry],
                    )
                } else {
                    (tx, ty, speed_mode, action_override, holding_screen, facing_target)
                };

            let facing_rad = {
                let fx = facing_target[0] - my_xy[0];
                let fy = facing_target[1] - my_xy[1];
                if libm::hypot(fx, fy) > 1.0e-4 {
                    libm::atan2(fy, fx)
                } else {
                    self.state.players[usize::from(roster)].facing_rad
                }
            };

            let final_target_xy =
                if h.intent.kind == IntentKind::SetScreen && speed_mode == SpeedMode::HoldGround {
                    my_xy
                } else {
                    [tx, ty]
                };
            self.player_harnesses[slot].motor = MotorCommand {
                target_xy: final_target_xy,
                speed_mode,
                facing_rad,
                active: true,
                action_override,
                holding_screen,
                crash_board: h.intent.kind == IntentKind::CrashBoard,
                avoidance_exempt: (h.intent.kind == IntentKind::SetScreen
                    && speed_mode == SpeedMode::HoldGround)
                    || oob_live_reentry,
            };
            if self.diagnostic_probe.is_some() {
                let veto = if is_unplanted_catch_handler {
                    Some("unplanted_catch_hold")
                } else if (is_ball_handler && self.state.ball.ball_state == BallState::PassFlight)
                    || (!is_ball_handler
                        && h.belief.ball.in_flight
                        && h.intent.kind == IntentKind::SetScreen)
                {
                    Some("ball_in_flight")
                } else if team_idx != off_idx
                    && self.state.players[usize::from(roster)].contact_recovery_ticks > 0
                    && matches!(
                        h.intent.kind,
                        IntentKind::GuardBall
                            | IntentKind::FightOverScreen
                            | IntentKind::GoUnderScreen
                    )
                {
                    Some("screen_blocked")
                } else if nav_clamped {
                    Some("out_of_bounds_clamped")
                } else {
                    None
                };
                if let Some(reason) = veto {
                    self.backfill_diagnostic_execution(slot, None, Some(reason));
                } else {
                    self.backfill_diagnostic_execution(slot, Some(h.intent.kind.as_str()), None);
                }
            }

            // 防守人处于自身 ContestShot 意图且在自身 WorldBelief 中观测到对手公开投篮起势时，
            // 通过 L2 SSOT `try_trigger_defender_contest_jump` 提交起跳封盖（允许贴身 <= 2.2m 起跳）
            if h.intent.kind == IntentKind::ContestShot
                && team_idx != off_idx
                && h.intent.target_slot < 10
            {
                let target_b = h.belief.actors[usize::from(h.intent.target_slot)];
                let shooter_windup = target_b.active
                    && matches!(
                        PlayerActionState::from_u8(target_b.action_cue),
                        Some(
                            PlayerActionState::ShootJumper
                                | PlayerActionState::Layup
                                | PlayerActionState::Dunk
                        )
                    );
                let mut contesting_in_air = {
                    let dp = &self.state.players[usize::from(roster)];
                    dp.action_state == PlayerActionState::ContestJump
                        && (dp.z_m > 0.02 || dp.vz_m_s > 0.0)
                };
                if shooter_windup {
                    let d_to_shooter =
                        libm::hypot(target_b.pos_xy[0] - my_xy[0], target_b.pos_xy[1] - my_xy[1]);
                    if d_to_shooter <= 2.2 {
                        let vert_attr = f64::from(
                            self.teams[team_idx].players[usize::from(roster) % 15].attributes
                                [AttrIdx::Vertical],
                        );
                        let dp = &mut self.state.players[usize::from(roster)];
                        if crate::engine::l2_rules::shot_execution::try_trigger_defender_contest_jump(
                            dp,
                            vert_attr,
                        ) {
                            contesting_in_air = true;
                        }
                    }
                }
                if contesting_in_air {
                    self.player_harnesses[slot].motor.action_override =
                        Some(PlayerActionState::ContestJump);
                    self.player_harnesses[slot].motor.speed_mode = SpeedMode::HoldGround;
                }
            }
        }
    }

    /// 持球动作提交：推进正在进行的投篮风摆/起跳，或根据持球人的 `ActiveIntent` 执行投篮、传球、突破或背打。
    pub(in crate::engine) fn commit_ball_handler_action(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        attack_dir: f64,
    ) -> Result<(), RngBudgetExceeded> {
        let slot = usize::from(owner_slot);
        let (ox, oy) = {
            let p = &self.state.players[usize::from(owner_r)];
            (p.x_m, p.y_m)
        };

        // 0. 推进正在进行中的投篮风摆 / ShotLifecycle 释放（保证 shot_lifecycle 100% 闭环）
        if let Some(pending) = self.state.ball.pending_release {
            if pending.shooter_roster_idx == owner_r {
                if self.landing_zone_foul_during_windup(off_idx, owner_r)? {
                    self.backfill_diagnostic_execution(slot, None, Some("landing_zone_foul"));
                    return Ok(());
                }
                let release_due = if self.state.shot_lifecycle.is_active() {
                    self.state
                        .shot_lifecycle
                        .release_at_tick
                        .is_some_and(|t| self.state.sim_tick >= t)
                } else {
                    self.state.players[usize::from(owner_r)].shot_windup_ticks <= 1
                };
                if release_due {
                    let (nearest_def_slot, nearest_def_r, min_def_d) =
                        self.find_nearest_defender_physical(def_idx, ox, oy);
                    let takeoff_snapshot = self.state.shot_lifecycle.takeoff_snapshot;
                    let off_screen =
                        self.pending_shot_off_screen == Some((self.state.possession_id, owner_r));
                    self.state.players[usize::from(owner_r)].shot_windup_ticks = 0;
                    self.state.ball.pending_release = None;
                    self.state.shot_lifecycle = ShotLifecycleState::default();
                    self.pending_shot_off_screen = None;
                    self.release_field_goal(
                        off_idx,
                        owner_slot,
                        owner_r,
                        nearest_def_slot,
                        nearest_def_r,
                        min_def_d,
                        pending.is_catch_and_shoot,
                        pending.deferred_foul,
                        takeoff_snapshot,
                        off_screen,
                    )?;
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_RELEASED);
                    if self.player_harnesses[slot].intent.kind == IntentKind::Shoot {
                        self.backfill_diagnostic_execution(slot, Some("shoot"), None);
                    } else {
                        self.backfill_diagnostic_execution(
                            slot,
                            None,
                            Some("pending_shot_release"),
                        );
                    }
                    return Ok(());
                } else {
                    let p = &mut self.state.players[usize::from(owner_r)];
                    p.shot_windup_ticks = p.shot_windup_ticks.saturating_sub(1);
                    if self.player_harnesses[slot].intent.kind == IntentKind::Shoot {
                        self.backfill_diagnostic_execution(slot, Some("shoot"), None);
                    } else {
                        self.backfill_diagnostic_execution(slot, None, Some("pending_shot_windup"));
                    }
                    return Ok(());
                }
            }
        }

        // 若有活球挡拆掩护接触，先记录 PnR 审计（避免持球人擦碰掩护处于 contact_recovery 时漏记）
        let used_screen_recently = self.state.play_screen_contact_ds[off_idx] > 0
            || self.state.screen_ready_ticks[off_idx] > 0
            || self.screen_used_this_tick;
        if (self.state.play_screen_contact_ds[off_idx] > 0 || self.screen_used_this_tick)
            && self.pending_audit.pnr_events.is_empty()
        {
            let pre_sw = self.consume_pre_switch_triggered(def_idx);
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: if off_idx == 0 {
                    CommandSide::Home
                } else {
                    CommandSide::Away
                },
                coverage: self.audit_defensive_coverage(def_idx),
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: false,
                extra_pass_to_corner: false,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: pre_sw,
                big_forced_iso: false,
            });
        }

        let intent = self.player_harnesses[slot].intent;
        // L2/L3 统一前置合法性掩码（与 affordance/on_ball.rs 同源，消除静默否决空转）
        {
            let legality = self.on_ball_action_legality(owner_r);
            if legality.in_action_recovery {
                self.backfill_diagnostic_execution(slot, None, Some("in_action_recovery"));
                return Ok(());
            }
            if legality.unplanted_catch_hold {
                self.backfill_diagnostic_execution(slot, None, Some("unplanted_catch_hold"));
                return Ok(());
            }
            if legality.planted_catch_only_shoot_or_pass
                && !matches!(intent.kind, IntentKind::Shoot | IntentKind::Pass)
            {
                self.backfill_diagnostic_execution(slot, None, Some("unplanted_catch_hold"));
                return Ok(());
            }
        }
        // 同步本队自教练观测帧（仅本方公开意图遥测，0 堆分配）
        self.intent.decision_owner[off_idx] = Some((self.state.possession_id, owner_slot, owner_r));
        self.intent.self_coach[off_idx].decision_action = match intent.kind {
            IntentKind::Shoot => 0,
            IntentKind::Pass => 1,
            IntentKind::Drive => 2,
            IntentKind::PostUp => 3,
            IntentKind::CallScreen => 4,
            _ => 5,
        };
        let rim_xy = self.geom.rim_xy(attack_dir);

        match intent.kind {
            IntentKind::Shoot => {
                // 0.3s 规则检查：若剩余时间不足且非空中补篮则不合法
                if self.state.ball.live_ball_03s_restricted {
                    self.backfill_diagnostic_execution(
                        slot,
                        None,
                        Some("live_ball_03s_restricted"),
                    );
                    return Ok(());
                }
                let dist_rim = libm::hypot(rim_xy.0 - ox, rim_xy.1 - oy);
                let form = if dist_rim < 2.25 {
                    let dunk_attr = self.teams[off_idx].players[usize::from(owner_r) % 15]
                        .attributes[AttrIdx::Dunk];
                    if dunk_attr >= 80 && dist_rim < 1.45 {
                        ShotForm::Dunk
                    } else {
                        ShotForm::Layup
                    }
                } else if dist_rim < 3.85
                    && !self.geom.is_three_pointer(ox, oy, attack_dir)
                    && self.state.players[usize::from(owner_r)].action_state
                        == PlayerActionState::Drive
                {
                    ShotForm::Floater
                } else {
                    ShotForm::Jumper
                };
                let is_catch_and_shoot =
                    self.state.players[usize::from(owner_r)].dribbles_since_catch == 0
                        && self
                            .state
                            .sim_tick
                            .saturating_sub(self.state.ball.last_pass_completed_tick)
                            <= 12;
                let action_for_windup = match form {
                    ShotForm::Dunk => PlayerActionState::Dunk,
                    ShotForm::Layup => PlayerActionState::Layup,
                    ShotForm::Jumper | ShotForm::Floater => PlayerActionState::ShootJumper,
                };
                let (pivot_lifted, already_airborne) = {
                    let sp = &self.state.players[usize::from(owner_r)];
                    (
                        sp.footwork.pivot_lifted_for_shot_or_pass,
                        sp.z_m > 0.0
                            || sp.vz_m_s > 0.0
                            || sp.footwork.dribble_status == DribbleStatus::AirborneWithBall,
                    )
                };
                let windup = if pivot_lifted {
                    0
                } else {
                    shot_windup_for(&self.tunables, action_for_windup, is_catch_and_shoot)
                };
                let (nearest_def_slot, nearest_def_r, min_def_d) =
                    self.find_nearest_defender_physical(def_idx, ox, oy);

                // 防守起跳封盖由防守人自身 translate_intents_to_motor 根据 WorldBelief 自主触发（无跨队读写）

                if windup == 0 {
                    self.release_field_goal(
                        off_idx,
                        owner_slot,
                        owner_r,
                        nearest_def_slot,
                        nearest_def_r,
                        min_def_d,
                        is_catch_and_shoot,
                        None,
                        None,
                        used_screen_recently,
                    )?;
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_RELEASED);
                } else {
                    let sim_tick = self.state.sim_tick;
                    let game_clock_ds = self.state.game_clock_ds;
                    let release_at = sim_tick.saturating_add(u32::from(windup));
                    let is_near_rim_finish = matches!(form, ShotForm::Layup | ShotForm::Dunk);
                    let takeoff_at = if is_near_rim_finish {
                        sim_tick
                    } else if windup <= 2 {
                        release_at
                    } else {
                        sim_tick.saturating_add(u32::from(windup - 1))
                    };
                    let shooter = &mut self.state.players[usize::from(owner_r)];
                    crate::engine::frames::register_gather(
                        &mut shooter.footwork,
                        shooter.x_m,
                        shooter.y_m,
                        sim_tick,
                        game_clock_ds,
                    );
                    shooter.action_state = shot_action_for(form);
                    shooter.action_timer_ds = u16::from(windup);
                    shooter.shot_windup_ticks = windup;
                    shooter.facing_rad = libm::atan2(rim_xy.1 - oy, rim_xy.0 - ox);
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.pending_release = Some(PendingShotRelease {
                        shooter_roster_idx: owner_r,
                        is_catch_and_shoot,
                        deferred_foul: None,
                    });
                    self.state.shot_lifecycle = if already_airborne {
                        ShotLifecycleState {
                            phase: ShotPhase::AirRise,
                            takeoff_at_tick: None,
                            release_at_tick: Some(release_at),
                            takeoff_snapshot: None,
                        }
                    } else {
                        ShotLifecycleState {
                            phase: ShotPhase::GroundPrep,
                            takeoff_at_tick: Some(takeoff_at),
                            release_at_tick: Some(release_at),
                            takeoff_snapshot: None,
                        }
                    };
                    if is_near_rim_finish && !already_airborne {
                        self.advance_shot_phase_before_vertical();
                    }
                    self.sync_ball_with_owner();
                    if used_screen_recently {
                        self.pending_shot_off_screen = Some((self.state.possession_id, owner_r));
                        if self.pending_audit.pnr_events.is_empty() {
                            let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
                            let pre_sw = self.consume_pre_switch_triggered(def_idx);
                            self.pending_audit.pnr_events.push(PnrAuditEvent {
                                tick: self.state.sim_tick,
                                possession_id: self.state.possession_id,
                                offense_side: if off_idx == 0 {
                                    CommandSide::Home
                                } else {
                                    CommandSide::Away
                                },
                                coverage: self.audit_defensive_coverage(def_idx),
                                handler_pullup_3: is_three,
                                passed_out_of_blitz: false,
                                roller_drew_help: false,
                                extra_pass_to_corner: false,
                                open_corner_3_attempt: false,
                                handler_tov: false,
                                pre_switch_triggered: pre_sw,
                                big_forced_iso: false,
                            });
                        }
                    }
                    // 起势阶段使用 SHOT_WINDUP 唤醒 GuardBall 防守人扑防，避免提前打断已在 ContestShot 中的封盖意图
                    self.interrupt_harnesses_on_world_event(abort_flags::SHOT_WINDUP);
                }
                self.backfill_diagnostic_execution(slot, Some("shoot"), None);
            }
            IntentKind::Pass => {
                let target_slot_u8 = intent.target_slot;
                if target_slot_u8 < 10 && usize::from(target_slot_u8) / 5 == off_idx {
                    let target_pos = usize::from(target_slot_u8) % 5;
                    let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
                    if target_r != ROSTER_IDX_NONE && target_r != owner_r {
                        self.execute_l3_pass(
                            off_idx,
                            owner_slot,
                            owner_r,
                            target_slot_u8,
                            target_r,
                            intent.target_xy,
                            used_screen_recently,
                        )?;
                    } else {
                        self.backfill_diagnostic_execution(slot, None, Some("invalid_pass_target"));
                    }
                } else {
                    self.backfill_diagnostic_execution(slot, None, Some("invalid_pass_target"));
                }
            }
            IntentKind::Drive => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                if shooter.footwork.dribble_status == DribbleStatus::Gathered {
                    self.backfill_diagnostic_execution(slot, None, Some("gathered_cannot_dribble"));
                    return Ok(());
                }
                let to_rim_x = rim_xy.0 - shooter.x_m;
                let to_rim_y = rim_xy.1 - shooter.y_m;
                let to_rim_d = libm::hypot(to_rim_x, to_rim_y).max(0.2);
                let rim_prog_v = (shooter.vx_m_s * to_rim_x + shooter.vy_m_s * to_rim_y) / to_rim_d;
                let in_body_contact = self.state.slot_contact_timer_ds[slot] > 0;
                if in_body_contact && rim_prog_v < 1.85 && to_rim_d > 2.0 {
                    self.player_harnesses[slot].drive_stall_ticks = self.player_harnesses[slot]
                        .drive_stall_ticks
                        .saturating_add(1);
                } else {
                    self.player_harnesses[slot].drive_stall_ticks = 0;
                }
                let stall_t = self.player_harnesses[slot].drive_stall_ticks;
                if stall_t >= 4 {
                    // 突破被防守人胸口持续顶住停滞（>=0.4s）：反馈解锁 L3 重决策（分球/呼掩护/背打/撤步），绝不由 motor 强行合球死球
                    self.player_harnesses[slot].intent.commit_ticks = 0;
                    self.player_harnesses[slot].next_decision_tick = self.state.sim_tick;
                    if stall_t >= 5 {
                        shooter.action_state = PlayerActionState::Dribble;
                        self.player_harnesses[slot].intent.kind = IntentKind::Hold;
                        self.player_harnesses[slot].drive_stall_ticks = 0;
                        self.sync_ball_with_owner();
                        return Ok(());
                    }
                }
                let initiating_drive = shooter.action_state != PlayerActionState::Drive;
                shooter.action_state = PlayerActionState::Drive;
                shooter.action_timer_ds =
                    shooter
                        .action_timer_ds
                        .max(if initiating_drive { 5 } else { 4 });
                begin_live_dribble(shooter);
                self.state.ball.ball_state = BallState::Dribble;
                self.sync_ball_with_owner();
                if used_screen_recently && self.pending_audit.pnr_events.is_empty() {
                    let pre_sw = self.consume_pre_switch_triggered(def_idx);
                    self.pending_audit.pnr_events.push(PnrAuditEvent {
                        tick: self.state.sim_tick,
                        possession_id: self.state.possession_id,
                        offense_side: if off_idx == 0 {
                            CommandSide::Home
                        } else {
                            CommandSide::Away
                        },
                        coverage: self.audit_defensive_coverage(def_idx),
                        handler_pullup_3: false,
                        passed_out_of_blitz: false,
                        roller_drew_help: false,
                        extra_pass_to_corner: false,
                        open_corner_3_attempt: false,
                        handler_tov: false,
                        pre_switch_triggered: pre_sw,
                        big_forced_iso: false,
                    });
                }
                self.interrupt_harnesses_on_world_event(abort_flags::HANDLER_DRIVING);
            }
            IntentKind::PostUp => {
                let p = &mut self.state.players[usize::from(owner_r)];
                if p.footwork.dribble_status == DribbleStatus::Gathered {
                    self.backfill_diagnostic_execution(slot, None, Some("gathered_cannot_dribble"));
                    return Ok(());
                }
                p.action_state = PlayerActionState::PostBackdown;
                p.action_timer_ds = p.action_timer_ds.max(4);
                begin_live_dribble(p);
                self.state.ball.ball_state = BallState::Dribble;
                self.sync_ball_with_owner();
            }
            IntentKind::CallScreen | IntentKind::Hold => {
                let dist_to_tgt = libm::hypot(intent.target_xy[0] - ox, intent.target_xy[1] - oy);
                let mut started_controlled_dribble = false;
                {
                    let p = &mut self.state.players[usize::from(owner_r)];
                    if p.action_state == PlayerActionState::Drive {
                        p.action_state = PlayerActionState::Dribble;
                    }
                    if intent.kind == IntentKind::Hold
                        && p.footwork.dribble_status != DribbleStatus::Gathered
                        && dist_to_tgt > 0.35
                    {
                        begin_live_dribble(p);
                        p.action_state = PlayerActionState::Dribble;
                        started_controlled_dribble = true;
                    }
                }
                if started_controlled_dribble {
                    self.state.ball.ball_state = BallState::Dribble;
                    self.sync_ball_with_owner();
                }
            }
            _ => {}
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_l3_pass(
        &mut self,
        off_idx: usize,
        passer_slot_u8: u8,
        passer_r: u8,
        target_slot_u8: u8,
        target_r: u8,
        lead_xy: [f64; 2],
        used_screen_recently: bool,
    ) -> Result<(), RngBudgetExceeded> {
        let def_idx = 1 - off_idx;
        let (px, py) = {
            let p = &self.state.players[usize::from(passer_r)];
            (p.x_m, p.y_m)
        };
        let (rx, ry, rvx, rvy) = {
            let rp = &self.state.players[usize::from(target_r)];
            (rp.x_m, rp.y_m, rp.vx_m_s, rp.vy_m_s)
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let passer_snap = &self.teams[off_idx].players[usize::from(passer_r) % 15];
        let pass_skill = (0.65 * f64::from(passer_snap.attributes[AttrIdx::PassAccuracy])
            + 0.35 * f64::from(passer_snap.attributes[AttrIdx::Strength]))
            / 99.0;
        let sc_urg = ((60.0 - f64::from(self.state.shot_clock_ds.unwrap_or(240).min(240))) / 60.0)
            .clamp(0.0, 1.0);
        let raw_init_dist = libm::hypot(rx - px, ry - py).max(0.5);
        let pass_speed_mps = crate::physics::pass::dynamic_pass_speed_mps(
            crate::physics::pass::CHEST,
            raw_init_dist,
            pass_skill,
            0.25,
            sc_urg,
            self.tunables.physics.pass_speed_min_max,
        );
        let target_cue = self.player_harnesses[usize::from(passer_slot_u8)]
            .belief
            .actors[usize::from(target_slot_u8)]
        .signal_cue;
        let raw_lead = crate::engine::l3_cognition::affordance::pass_lead_factor(
            [rx, ry],
            [rvx, rvy],
            rim_xy,
            target_cue,
        );
        // 长传/后场推进传球随距离衰减提前量，防止外推点超出接球人物理可达包络
        let raw_pass_dist = libm::hypot(rx - px, ry - py);
        let dist_decay = crate::engine::l2_rules::pass_flight::pass_lead_dist_decay(raw_pass_dist);
        let lead_factor = raw_lead * dist_decay;
        let Some(validated_lead) = feasibility::solve_intercept_xy(
            &self.geom,
            [px, py],
            [rx, ry],
            [rvx, rvy],
            pass_speed_mps,
            lead_factor,
        ) else {
            // Receiver is out of bounds or sprinting OOB: abort pass and re-evaluate.
            let h = &mut self.player_harnesses[usize::from(passer_slot_u8)];
            h.next_decision_tick = self.state.sim_tick;
            h.intent.commit_ticks = 0;
            self.backfill_diagnostic_execution(
                usize::from(passer_slot_u8),
                None,
                Some("pass_target_oob_aborted"),
            );
            return Ok(());
        };
        // 尊重 L3 传球意图目标 `lead_xy`：若其合法在界内且位于接球人可达包络内（<= 1.25m 偏差），直接沿用并钳制至安全接球区；否则回退至运动学截点
        let safe_catch_bounds = self.geom.inbounds_nav_bounds_xy(
            feasibility::PASS_CATCH_MARGIN_X_M,
            feasibility::PASS_CATCH_MARGIN_Y_M,
        );
        let lead_xy = if lead_xy[0].is_finite()
            && lead_xy[1].is_finite()
            && !self.geom.is_out_of_bounds(lead_xy[0], lead_xy[1])
        {
            let (cx, cy) = safe_catch_bounds.clamp(lead_xy[0], lead_xy[1]);
            let dev = libm::hypot(cx - validated_lead[0], cy - validated_lead[1]);
            if dev <= 1.25 {
                [cx, cy]
            } else {
                let s = 1.25 / dev;
                let (bx, by) = safe_catch_bounds.clamp(
                    validated_lead[0] + (cx - validated_lead[0]) * s,
                    validated_lead[1] + (cy - validated_lead[1]) * s,
                );
                [bx, by]
            }
        } else {
            validated_lead
        };
        let dist = libm::hypot(lead_xy[0] - px, lead_xy[1] - py).max(0.5);
        let target_rim_dist_m = libm::hypot(lead_xy[0] - rim_xy.0, lead_xy[1] - rim_xy.1);
        let passer_rim_dist_m = libm::hypot(px - rim_xy.0, py - rim_xy.1);

        // 基于传球人局部 WorldBelief 与 L3 on_ball 共享 scan_pass_lane 单一真源评估传球通道拥挤度：
        // 避免持球人身侧/身后的贴防人被 clamp 到 t=0.08 而将空旷横传误判为 1.5s 高吊彩虹球。
        let belief = self.player_harnesses[usize::from(passer_slot_u8)].belief;
        // pass_speed_mps 由 dynamic_pass_speed_mps 计算，已内含 long_pass_drag_factor，不再重复折减
        let est_direct_dt = (dist / pass_speed_mps.max(9.5)).clamp(0.18, 1.15);
        let (min_lane_d, _) = super::affordance::scan_pass_lane(
            &belief,
            def_idx,
            [px, py],
            lead_xy,
            dist,
            est_direct_dt,
        );
        let lane_risk = ((1.85 - min_lane_d) / 1.85).clamp(0.0, 1.0);
        let target_wingspan =
            self.teams[off_idx].players[usize::from(target_r) % 15].physical.wingspan_cm;
        let is_tactical_dho_pair = self.is_active_dho_pair(
            off_idx,
            usize::from(passer_slot_u8),
            usize::from(target_slot_u8),
        );
        let target_bracing_screen =
            self.state.players[usize::from(target_r)].action_state == PlayerActionState::SetScreen;
        let is_dho = super::chain_physics::is_dho_handoff_geometry(
            [px, py],
            [rx, ry],
            passer_snap.physical.wingspan_cm,
            target_wingspan,
            is_tactical_dho_pair,
            used_screen_recently,
            target_bracing_screen,
        );
        let is_outlet = passer_rim_dist_m > self.geom.half_length_m && dist >= 9.0;
        let pass_kind = crate::engine::select_pass_kind(
            is_dho,
            false,
            lane_risk,
            if is_dho { raw_pass_dist } else { dist },
            target_rim_dist_m,
            is_outlet,
            passer_rim_dist_m,
        );

        // 贴身手递手（HANDOFF）采用 1 拍零大提前量怀中交接；常规传球按最终 pass_kind 与 lane_risk 重算截点与飞行拍数
        let (lead_xy, flight_ticks) = if pass_kind == crate::physics::pass::HANDOFF {
            let raw_t = super::chain_physics::handoff_transfer_target_xy([rx, ry], [rvx, rvy]);
            let (cx, cy) = safe_catch_bounds.clamp(raw_t[0], raw_t[1]);
            let h_xy = if self.state.ball_in_frontcourt && cx * attack_dir <= 0.35 {
                lead_xy
            } else {
                [cx, cy]
            };
            (h_xy, 1u16)
        } else {
            let actual_pass_speed_mps = crate::physics::pass::dynamic_pass_speed_mps(
                pass_kind,
                dist,
                pass_skill,
                lane_risk,
                sc_urg,
                self.tunables.physics.pass_speed_min_max,
            );
            let refined_xy = feasibility::solve_intercept_xy(
                &self.geom,
                [px, py],
                [rx, ry],
                [rvx, rvy],
                actual_pass_speed_mps,
                lead_factor,
            )
            .filter(|xy| {
                safe_catch_bounds.violation(xy[0], xy[1]) <= 0.0
                    && !(self.state.ball_in_frontcourt && xy[0] * attack_dir <= 0.35)
            })
            .unwrap_or(lead_xy);
            let dyn_dur = crate::physics::pass::dynamic_duration_s(
                pass_kind,
                [px, py, 1.35],
                [refined_xy[0], refined_xy[1], 1.30],
                pass_skill,
                lane_risk,
                sc_urg,
                self.tunables.physics.pass_speed_min_max,
            );
            (refined_xy, (dyn_dur * 10.0).round().clamp(2.0, 22.0) as u16)
        };
        let start_pos_m = [px, py, 1.35];
        let target_pos_m = [lead_xy[0], lead_xy[1], 1.30];
        let dur_s = f64::from(flight_ticks) * 0.1;
        let init_vel =
            crate::physics::pass::velocity(pass_kind, start_pos_m, target_pos_m, 0.0, dur_s);

        let is_extra_pass = self
            .state
            .sim_tick
            .saturating_sub(self.state.ball.last_pass_completed_tick)
            <= 6;

        let passer_court = CourtSlot::try_from_raw(passer_slot_u8)
            .unwrap_or_else(|| CourtSlot::from_team_pos(off_idx, 0).unwrap());
        let target_court = CourtSlot::try_from_raw(target_slot_u8)
            .unwrap_or_else(|| CourtSlot::from_team_pos(off_idx, 1).unwrap());

        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;
        self.state.ball.last_touched_by_slot = Some(passer_slot_u8);
        self.state.ball.position_m = [px, py, 1.35 + BALL_RADIUS_M];
        self.state.ball.velocity_m_s = init_vel;
        let (passer_acc, passer_vis) = {
            let attrs = &self.teams[off_idx].players[usize::from(passer_r) % 15].attributes;
            (attrs[AttrIdx::PassAccuracy], attrs[AttrIdx::PassVision])
        };
        let target_hands =
            self.teams[off_idx].players[usize::from(target_r) % 15].attributes[AttrIdx::HandsCatch];
        let mut nearest_passer_def = f64::INFINITY;
        let mut passer_close_defs = 0u8;
        for &dr in &self.state.team_states[def_idx].active_lineup_slots {
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let d_player = &self.state.players[usize::from(dr)];
            let d_snap = &self.teams[def_idx].players[usize::from(dr) % 15];
            let d = libm::hypot(d_player.x_m - px, d_player.y_m - py);
            if d < nearest_passer_def {
                nearest_passer_def = d;
            }
            let reach_bonus = crate::physics::pass::defender_reach_bonus_m(
                d_snap.physical.reach_radius_m(),
                d_snap.physical.shoulder_half_width_m(),
            );
            if d < crate::physics::pass::close_defender_radius_m(reach_bonus) {
                passer_close_defs = passer_close_defs.saturating_add(1);
            }
        }
        let (raw_bobble_prob, _) = crate::physics::pass::passer_pressure_bobble_prob_and_loss(
            passer_acc,
            passer_vis,
            target_hands,
            nearest_passer_def,
            passer_close_defs,
        );
        // 贴身手递手在躯干屏蔽下交接更稳健，除非防守人紧贴掏球（< 0.75m）
        let bobble_prob = if pass_kind == crate::physics::pass::HANDOFF && nearest_passer_def >= 0.75 {
            raw_bobble_prob * 0.25
        } else {
            raw_bobble_prob
        };
        let will_bobble = if bobble_prob > 0.0 {
            let p_cid = canonical_actor_id(
                self.canonical_team_ids[off_idx],
                usize::from(passer_r) % 15,
            );
            let u_press = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                p_cid,
                RngPurpose::StealRoll,
            )?;
            u_press < bobble_prob
        } else {
            false
        };

        self.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: passer_court,
            target_slot: target_court,
            pass_kind,
            is_extra_pass,
            ticks_elapsed: 0,
            total_flight_ticks: flight_ticks,
            start_pos_m,
            target_pos_m,
            intercepted_by: None,
            will_bobble,
        });

        {
            let p = &mut self.state.players[usize::from(passer_r)];
            p.action_state = PlayerActionState::Pass;
            p.action_timer_ds = 2;
            p.facing_rad = libm::atan2(lead_xy[1] - py, lead_xy[0] - px);
            p.footwork.release_tick = Some(self.state.sim_tick);
        }

        self.push_event(GameRecordEventPayload::PassReleased {
            passer_roster_idx: passer_r,
            target_roster_idx: target_r,
            pass_kind,
            is_extra_pass: u8::from(is_extra_pass),
            flight_ticks,
        });

        if used_screen_recently && self.pending_audit.pnr_events.is_empty() {
            let pre_sw = self.consume_pre_switch_triggered(def_idx);
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: if off_idx == 0 {
                    CommandSide::Home
                } else {
                    CommandSide::Away
                },
                coverage: self.audit_defensive_coverage(def_idx),
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: false,
                extra_pass_to_corner: is_extra_pass,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: pre_sw,
                big_forced_iso: false,
            });
        }

        // 严格主体独立性：绝不跨队写入防守轮转状态！仅发出公开传球飞行事件通知。
        self.interrupt_harnesses_on_world_event(
            abort_flags::PASS_IN_FLIGHT | abort_flags::BALL_OWNER_CHANGED,
        );
        self.backfill_diagnostic_execution(usize::from(passer_slot_u8), Some("pass"), None);
        Ok(())
    }

    fn find_nearest_defender_physical(&self, def_idx: usize, ox: f64, oy: f64) -> (u8, u8, f64) {
        let mut best_slot = (def_idx * 5) as u8;
        let mut best_r = ROSTER_IDX_NONE;
        let mut best_d = 99.0_f64;
        for d_pos in 0..5 {
            let dr = self.state.team_states[def_idx].active_lineup_slots[d_pos];
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let dp = &self.state.players[usize::from(dr)];
            let d = libm::hypot(dp.x_m - ox, dp.y_m - oy);
            if d < best_d {
                best_d = d;
                best_r = dr;
                best_slot = (def_idx * 5 + d_pos) as u8;
            }
        }
        (best_slot, best_r, best_d)
    }
}

impl SimulationEngine {
    /// L3 投篮飞行与篮板争抢目标规划（0-alloc、180°主客对称）：
    /// 统一处理冲板分配（`CrashAssignments`）、防守人卡位/追球分工、防守三秒退禁区让渡、
    /// 界外球放行判断、`ReboundTarget` 与 `ReboundJump` 策略钩子，并产出纯运动指令交给 L1 执行。
    pub(in crate::engine) fn plan_shot_or_rebound_motor_plans(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        during_shot_flight: bool,
    ) -> [crate::engine::l1_physics::physics::ShotReboundMotorPlan; 10] {
        use crate::engine::l1_physics::physics::{
            predict_rebound_intercept, NavigationVelocity, ShotReboundMotorPlan,
        };
        use crate::enums::{BackboardContact, ScrambleOrigin};
        use crate::execution_hooks;
        use crate::physics::projectile::BallGroundParams;

        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let ball_pos = self.state.ball.position_m;
        let ball_velocity = self.state.ball.velocity_m_s;
        let ball_xy = (ball_pos[0], ball_pos[1]);
        let nav_b = self.geom.inbounds_nav_bounds(0.45);
        let carom_active = !during_shot_flight
            || self.state.ball.rim_touched_this_shot
            || self.state.ball.backboard_contact_this_shot != BackboardContact::None;
        let [ground_restitution, ground_tangential_keep, ground_roll_decel] =
            self.tunables.physics.ball_ground_params;
        let rebound_intercept_xy = if carom_active {
            predict_rebound_intercept(
                ball_pos,
                ball_velocity,
                2.55,
                BallGroundParams {
                    restitution: ground_restitution,
                    tangential_keep: ground_tangential_keep,
                    roll_decel_m_s2: ground_roll_decel,
                },
                nav_b,
            )
        } else {
            ball_xy
        };
        let can_jump_for_rebound = !during_shot_flight
            && !matches!(
                self.state.scramble_origin,
                Some(ScrambleOrigin::FromLoosePass { .. })
            );

        let crash_cnt = (self.teams[off_idx].tactics.orb_crash_count as usize).min(3);
        let mut ranked_crashers = [(usize::MAX, f64::NEG_INFINITY); 5];
        for (slot, &roster) in self.state.team_states[off_idx]
            .active_lineup_slots
            .iter()
            .enumerate()
        {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
            let player = &self.state.players[usize::from(roster)];
            let distance = libm::hypot(player.x_m - rim_xy.0, player.y_m - rim_xy.1);
            let priority = snap.tendencies.crash_orb
                + f64::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0
                - 0.08 * distance;
            ranked_crashers[slot] = (slot, priority);
        }
        ranked_crashers.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut default_crash = [false; 5];
        let mut l3_crash_count = 0usize;
        for &(p_pos, _) in &ranked_crashers {
            if p_pos == usize::MAX || l3_crash_count >= crash_cnt {
                continue;
            }
            let h_slot = off_idx * 5 + p_pos;
            if self.player_harnesses[h_slot].motor.crash_board {
                default_crash[p_pos] = true;
                l3_crash_count += 1;
            }
        }
        if l3_crash_count < crash_cnt {
            for &(slot, _) in &ranked_crashers {
                if l3_crash_count >= crash_cnt {
                    break;
                }
                if slot != usize::MAX && !default_crash[slot] {
                    default_crash[slot] = true;
                    l3_crash_count += 1;
                }
            }
        }
        let team = self.team_policy_observation(off_idx);
        let observation = execution_hooks::CrashObservation {
            team,
            max_crashers: crash_cnt as u8,
            shot_in_flight: during_shot_flight,
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::CrashAssignments>(team.side),
            &observation,
            &[],
            &default_crash,
            |defaults| Some(*defaults),
            |mask| {
                mask.iter().filter(|&&assigned| assigned).count() <= crash_cnt
                    && mask
                        .iter()
                        .zip(team.lineup)
                        .all(|(&assigned, r)| !assigned || r.is_some())
            },
        );
        let crash = self
            .accept_policy::<execution_hooks::CrashAssignments>(off_idx, proposed)
            .unwrap_or(default_crash);

        let mut ranked_defenders = [(usize::MAX, f64::INFINITY); 5];
        for (p_pos, &roster) in self.state.team_states[def_idx]
            .active_lineup_slots
            .iter()
            .enumerate()
        {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let p = &self.state.players[usize::from(roster)];
            let d = libm::hypot(
                rebound_intercept_xy.0 - p.x_m,
                rebound_intercept_xy.1 - p.y_m,
            );
            ranked_defenders[p_pos] = (p_pos, d);
        }
        ranked_defenders.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut def_pursue_intercept = [false; 5];
        let max_def_pursuers = 2usize;
        for &(p_pos, _) in ranked_defenders.iter().take(max_def_pursuers) {
            if p_pos == usize::MAX {
                break;
            }
            def_pursue_intercept[p_pos] = true;
        }

        let mut plans = [ShotReboundMotorPlan::default(); 10];
        for team_idx in 0..2 {
            let is_off = team_idx == off_idx;
            for (p_pos, &is_crashing) in crash.iter().enumerate() {
                let slot = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r as usize) - team_idx * 15;
                let snap = &self.teams[team_idx].players[rank];
                let mut box_target = ROSTER_IDX_NONE;
                let mut def_holding_boxout = false;
                let retreat_lane_xy = |base_depth_m: f64| -> (f64, f64) {
                    let my_lat = self.state.players[r as usize].y_m * attack_dir;
                    let mut n_ret = 0usize;
                    let mut rank_lat = 0usize;
                    for op in 0..5 {
                        if crash[op] {
                            continue;
                        }
                        let or = self.state.team_states[off_idx].active_lineup_slots[op];
                        if or == ROSTER_IDX_NONE {
                            continue;
                        }
                        n_ret += 1;
                        if op == p_pos {
                            continue;
                        }
                        let op_lat = self.state.players[or as usize].y_m * attack_dir;
                        if op_lat < my_lat - 1.0e-6
                            || ((op_lat - my_lat).abs() <= 1.0e-6 && op < p_pos)
                        {
                            rank_lat += 1;
                        }
                    }
                    let target_y = if n_ret <= 1 {
                        self.state.players[r as usize].y_m.clamp(-5.4, 5.4)
                    } else {
                        let frac = (rank_lat as f64) / ((n_ret - 1) as f64);
                        (-5.4 + 10.8 * frac) * attack_dir
                    };
                    let target_x = rim_xy.0 - attack_dir * (base_depth_m + ((rank_lat % 2) as f64) * 1.4);
                    (target_x, target_y)
                };
                let (raw_tx, raw_ty) = if during_shot_flight && !carom_active {
                    if is_off {
                        if is_crashing {
                            let m = self.player_harnesses[slot].motor;
                            if m.crash_board {
                                (m.target_xy[0], m.target_xy[1])
                            } else {
                                let p_y = self.state.players[r as usize].y_m;
                                let side_off = if p_y > 1.0e-6 {
                                    1.55
                                } else if p_y < -1.0e-6 {
                                    -1.55
                                } else if p_pos % 2 == 1 {
                                    -1.55 * attack_dir
                                } else {
                                    1.55 * attack_dir
                                };
                                (rim_xy.0 - attack_dir * 1.65, side_off)
                            }
                        } else {
                            retreat_lane_xy(6.8)
                        }
                    } else if self.ruleset.clocks.defensive_3sec_enabled
                        && self.state.players[r as usize].paint_timer_ds >= 18
                        && self.player_harnesses[slot].motor.active
                        && self.player_harnesses[slot].intent.kind == IntentKind::StuntRecover
                    {
                        let m = self.player_harnesses[slot].motor;
                        (m.target_xy[0], m.target_xy[1])
                    } else {
                        let opp_pos =
                            (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                        let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                        let (mx, my) = if opp_r != ROSTER_IDX_NONE {
                            (
                                self.state.players[opp_r as usize].x_m,
                                self.state.players[opp_r as usize].y_m,
                            )
                        } else {
                            (rim_xy.0 - attack_dir * 2.5, 0.0)
                        };
                        box_target = opp_r;
                        let vx = rim_xy.0 - mx;
                        let vy = rim_xy.1 - my;
                        let vn = libm::hypot(vx, vy).max(0.4);
                        let opp_crashing = crash[opp_pos] || vn <= 4.2;
                        let visible_short_airball = ball_pos[2] < 2.8
                            && ball_velocity[2] < 0.0
                            && libm::hypot(ball_pos[0] - rim_xy.0, ball_pos[1] - rim_xy.1) > 4.0;
                        if visible_short_airball && def_pursue_intercept[p_pos] {
                            // 明显短投/三不沾下落阶段：主次防守人直接扑向抛体预测落点争控球权
                            nav_b.clamp(
                                ball_pos[0] + ball_velocity[0] * 0.45,
                                ball_pos[1] + ball_velocity[1] * 0.45,
                            )
                        } else if ranked_defenders[0].0 == p_pos {
                            // 主防守篮板手直接收缩保护篮下核心落点区
                            let (m_wt, r_wt) = if vn > 5.0 { (0.35, 0.65) } else { (0.30, 0.70) };
                            let box_x = (mx + (vx / vn) * 0.80) * m_wt
                                + (rim_xy.0 - attack_dir * 1.15) * r_wt;
                            let box_y = ((my + (vy / vn) * 0.85) * 0.72).clamp(-5.2, 5.2);
                            (box_x, box_y)
                        } else if def_pursue_intercept[p_pos] || opp_crashing {
                            // 其余卡位防守人贴紧各自冲板对位人的篮筐侧 0.85m 提前卡死身位，同时不向中轴盲目塌缩
                            let step_in = 0.85_f64.min((vn - 1.05).max(0.40));
                            let box_x = (mx + (vx / vn) * step_in) * 0.72
                                + (rim_xy.0 - attack_dir * 1.45) * 0.28;
                            let box_y = (my + (vy / vn) * step_in).clamp(-5.4, 5.4);
                            (box_x, box_y)
                        } else {
                            // 对位已退防外线：外线防守人仅向篮筐方向适度内收保护长篮板，同时保持宽侧接应通道（不向禁区扎堆）
                            let pinch = 1.45_f64.min((vn - 2.5).max(0.5));
                            let box_x = mx + (vx / vn) * pinch;
                            let box_y = (my + (vy / vn) * (pinch * 0.55)).clamp(-6.4, 6.4);
                            (box_x, box_y)
                        }
                    }
                } else if is_off && crash[p_pos] {
                    let p_cur = &self.state.players[r as usize];
                    let my_d = libm::hypot(
                        rebound_intercept_xy.0 - p_cur.x_m,
                        rebound_intercept_xy.1 - p_cur.y_m,
                    );
                    let is_closest_off = (0..5).all(|op| {
                        if op == p_pos || !crash[op] {
                            true
                        } else {
                            let or = self.state.team_states[team_idx].active_lineup_slots[op];
                            if or == ROSTER_IDX_NONE {
                                true
                            } else {
                                let op_p = &self.state.players[or as usize];
                                my_d <= libm::hypot(
                                    rebound_intercept_xy.0 - op_p.x_m,
                                    rebound_intercept_xy.1 - op_p.y_m,
                                ) + 1.0e-6
                            }
                        }
                    });
                    if is_closest_off {
                        rebound_intercept_xy
                    } else {
                        // 次级冲板手占据弱侧二次补篮/外弹保护位，不与主抢手堆叠到同一落点
                        let side_sgn = if p_cur.y_m > rebound_intercept_xy.1 + 1.0e-6 {
                            1.0
                        } else if p_cur.y_m < rebound_intercept_xy.1 - 1.0e-6 {
                            -1.0
                        } else {
                            attack_dir
                        };
                        (
                            rim_xy.0 - attack_dir * 2.35,
                            (rebound_intercept_xy.1 + side_sgn * 2.45).clamp(-5.2, 5.2),
                        )
                    }
                } else if !is_off {
                    if def_pursue_intercept[p_pos] {
                        if ranked_defenders[0].0 == p_pos {
                            rebound_intercept_xy
                        } else {
                            // 第二防守篮板手守弱侧主动冲抢位，与主抢手保持约 1.2m 间距避免堆叠，同时进入有效争抢半径协防保护后场板
                            let p_cur = &self.state.players[r as usize];
                            let sgn = if p_cur.y_m > rebound_intercept_xy.1 + 1.0e-6 {
                                1.0
                            } else if p_cur.y_m < rebound_intercept_xy.1 - 1.0e-6 {
                                -1.0
                            } else {
                                attack_dir
                            };
                            (
                                (rebound_intercept_xy.0 - attack_dir * 0.40).clamp(nav_b.min_x, nav_b.max_x),
                                (rebound_intercept_xy.1 + sgn * 1.20).clamp(nav_b.min_y, nav_b.max_y),
                            )
                        }
                    } else {
                        let opp_pos =
                            (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                        let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                        let p_cur = &self.state.players[r as usize];
                        if opp_r != ROSTER_IDX_NONE {
                            let opp = &self.state.players[opp_r as usize];
                            let d_self_to_opp =
                                libm::hypot(opp.x_m - p_cur.x_m, opp.y_m - p_cur.y_m);
                            let d_opp_to_int = libm::hypot(
                                rebound_intercept_xy.0 - opp.x_m,
                                rebound_intercept_xy.1 - opp.y_m,
                            );
                            if during_shot_flight || (d_self_to_opp <= 2.4 && d_opp_to_int <= 4.5) {
                                box_target = opp_r;
                                def_holding_boxout = true;
                                let vx = rebound_intercept_xy.0 - opp.x_m;
                                let vy = rebound_intercept_xy.1 - opp.y_m;
                                let vn = libm::hypot(vx, vy).max(0.4);
                                (opp.x_m + (vx / vn) * 0.85, opp.y_m + (vy / vn) * 0.85)
                            } else {
                                // 对位未冲板且非主抢手：稳守自身接应/退防通道，不再向篮下同一点堆叠
                                (p_cur.x_m, p_cur.y_m)
                            }
                        } else {
                            rebound_intercept_xy
                        }
                    }
                } else {
                    retreat_lane_xy(6.4)
                };

                let max_spd = crate::world_physics::offball_speed_mps_with_bounds(
                    snap.attributes[AttrIdx::TopSpeed],
                    self.tunables.physics.max_offball_speed_min_max_m_s,
                );
                let max_acc = crate::world_physics::ground_accel_mps2(
                    snap.attributes[AttrIdx::Acceleration],
                    snap.physical.weight_kg,
                );
                let (raw_tx, raw_ty) = if !during_shot_flight {
                    let p_cur = &self.state.players[r as usize];
                    let d_ball = libm::hypot(
                        rebound_intercept_xy.0 - p_cur.x_m,
                        rebound_intercept_xy.1 - p_cur.y_m,
                    );
                    let est_intercept_s =
                        ((d_ball - 1.25).max(0.0) / max_spd.max(4.0)).clamp(0.10, 0.75);
                    let opp_last_touch = self
                        .state
                        .ball
                        .last_touched_by_slot
                        .is_some_and(|s| usize::from(s) / 5 != team_idx);
                    let playable = feasibility::is_loose_ball_playable_inbounds(
                        &self.geom,
                        [ball_pos[0], ball_pos[1]],
                        [ball_velocity[0], ball_velocity[1]],
                        est_intercept_s,
                        0.25,
                    );
                    if !playable && opp_last_touch {
                        nav_b.clamp(p_cur.x_m, p_cur.y_m)
                    } else {
                        (raw_tx, raw_ty)
                    }
                } else {
                    (raw_tx, raw_ty)
                };
                let is_primary_rebounder = if !is_off {
                    ranked_defenders[0].0 == p_pos
                } else {
                    let p_cur = &self.state.players[r as usize];
                    let my_d = libm::hypot(
                        rebound_intercept_xy.0 - p_cur.x_m,
                        rebound_intercept_xy.1 - p_cur.y_m,
                    );
                    (0..5).all(|op| {
                        if op == p_pos {
                            true
                        } else {
                            let or = self.state.team_states[team_idx].active_lineup_slots[op];
                            if or == ROSTER_IDX_NONE {
                                true
                            } else {
                                let op_p = &self.state.players[or as usize];
                                my_d <= libm::hypot(
                                    rebound_intercept_xy.0 - op_p.x_m,
                                    rebound_intercept_xy.1 - op_p.y_m,
                                ) + 1.0e-6
                            }
                        }
                    })
                };
                let (mut raw_tx, mut raw_ty) = (raw_tx, raw_ty);
                // 投篮飞行与争抢自由篮板球时，仅主抢篮板手冲向落点，其余队友保持各自卡位/接应扇区，不堆叠到同一点
                if !is_primary_rebounder {
                    let p_cur = &self.state.players[r as usize];
                    let mut sep_x = 0.0_f64;
                    let mut sep_y = 0.0_f64;
                    for op in 0..5 {
                        if op == p_pos {
                            continue;
                        }
                        let or = self.state.team_states[team_idx].active_lineup_slots[op];
                        if or == ROSTER_IDX_NONE {
                            continue;
                        }
                        let op_p = &self.state.players[or as usize];
                        let dx = p_cur.x_m - op_p.x_m;
                        let dy = p_cur.y_m - op_p.y_m;
                        let d = libm::hypot(dx, dy);
                        let sep_r = 2.40;
                        if d < sep_r {
                            let (ux, uy) = if d > 1.0e-4 {
                                (dx / d, dy / d)
                            } else {
                                (0.0, attack_dir * if p_pos > op { 1.0 } else { -1.0 })
                            };
                            let push = (sep_r - d) * 1.85;
                            // 防守卡位时优先横向拉开扇区，避免把卡位防守人向远离篮筐方向推出油漆区导致丢前场板
                            if !is_off && (ux * attack_dir) < 0.0 {
                                sep_x += ux * push * 0.45;
                                let lat_sgn = if uy.abs() > 0.15 {
                                    uy.signum()
                                } else if p_pos > op {
                                    attack_dir
                                } else {
                                    -attack_dir
                                };
                                sep_y += lat_sgn * push * 1.05;
                            } else {
                                sep_x += ux * push;
                                sep_y += uy * push;
                            }
                        }
                    }
                    if libm::hypot(sep_x, sep_y) > 1.0e-4 {
                        raw_tx += sep_x;
                        raw_ty += sep_y;
                    }
                }
                let ([tx, ty], _) = {
                    let p_cur = &self.state.players[r as usize];
                    feasibility::project_nav_target(
                        &self.geom,
                        [p_cur.x_m, p_cur.y_m],
                        [p_cur.vx_m_s, p_cur.vy_m_s],
                        [raw_tx, raw_ty],
                        max_acc,
                        0.45,
                        0.45,
                    )
                };
                let reb_spd_scale = if !during_shot_flight {
                    if !is_off {
                        if def_holding_boxout {
                            0.78
                        } else {
                            0.90
                        }
                    } else if is_crashing {
                        0.90
                    } else {
                        0.80
                    }
                } else if is_off && is_crashing {
                    0.88
                } else if !is_off {
                    if carom_active && def_pursue_intercept[p_pos] {
                        0.90
                    } else {
                        0.84
                    }
                } else {
                    0.82
                };
                let player = self.player_policy_observation(team_idx, r);
                let observation = execution_hooks::ReboundObservation {
                    player,
                    ball_position_m: ball_pos,
                    shot_in_flight: during_shot_flight,
                    assigned_to_crash: is_off && crash[p_pos],
                };
                let defaults = execution_hooks::MovementChoice {
                    target_m: [tx, ty],
                    tempo: reb_spd_scale,
                    action: None,
                    cut: None,
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::ReboundTarget>(
                        player,
                        self.player_policy_slot(player.roster),
                    ),
                    &observation,
                    &[],
                    &defaults,
                    |value| Some(*value),
                    |movement| {
                        let [x, y] = movement.target_m;
                        x.is_finite()
                            && y.is_finite()
                            && nav_b.clamp(x, y) == (x, y)
                            && (0.0..=1.0).contains(&movement.tempo)
                            && movement.action.is_none()
                            && movement.cut.is_none()
                    },
                );
                let movement = Self::accept_policy_at::<execution_hooks::ReboundTarget>(
                    &mut self.first_policy_rejection,
                    self.state.sim_tick,
                    team_idx,
                    proposed,
                )
                .unwrap_or(execution_hooks::MovementChoice {
                    target_m: player.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                });
                let [mut tx, mut ty] = movement.target_m;
                let mut reb_spd_scale = movement.tempo;
                if let Some((rx, ry)) =
                    NavigationVelocity::reentry_target(&self.geom, &self.state.players[r as usize])
                {
                    tx = rx;
                    ty = ry;
                    reb_spd_scale = reb_spd_scale.max(0.98);
                }
                let p = &self.state.players[r as usize];
                let box_xy = if box_target != ROSTER_IDX_NONE {
                    let o = &self.state.players[box_target as usize];
                    Some((o.x_m, o.y_m))
                } else {
                    None
                };
                let facing_rad = if let Some((ox, oy)) = box_xy {
                    libm::atan2(oy - p.y_m, ox - p.x_m)
                } else if during_shot_flight
                    && libm::hypot(rim_xy.0 - p.x_m, rim_xy.1 - p.y_m) > 0.2
                {
                    libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m)
                } else if libm::hypot(ball_xy.0 - p.x_m, ball_xy.1 - p.y_m) > 0.2 {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                } else {
                    p.facing_rad
                };
                let mate_jumping_near = (0..5).any(|op| {
                    if op == p_pos {
                        return false;
                    }
                    let o_slot = team_idx * 5 + op;
                    let or = self.state.team_states[team_idx].active_lineup_slots[op];
                    if or == ROSTER_IDX_NONE {
                        return false;
                    }
                    let op_p = &self.state.players[or as usize];
                    let jumping = plans[o_slot].rebound_jump_vz.is_some()
                        || (op_p.z_m > 0.02 && op_p.action_state == PlayerActionState::ReboundJump);
                    jumping && libm::hypot(op_p.x_m - p.x_m, op_p.y_m - p.y_m) < 2.2
                });
                let rebound_jump_vz = if can_jump_for_rebound && !mate_jumping_near {
                    if let Some(jump_vz) =
                        self.compute_rebound_jump_takeoff_if_reachable(team_idx, slot, r)
                    {
                        use execution_hooks::Reaction::{Jump, StayDown};
                        let proposed = execution_hooks::decide_without_rng(
                            self.policies.at_player::<execution_hooks::ReboundJump>(
                                player,
                                self.state.players[r as usize].on_court_slot.map(|s| s % 5),
                            ),
                            &player,
                            &[StayDown, Jump],
                            &(),
                            |_| Some(Jump),
                            |_| true,
                        );
                        if Self::accept_policy_at::<execution_hooks::ReboundJump>(
                            &mut self.first_policy_rejection,
                            self.state.sim_tick,
                            team_idx,
                            proposed,
                        ) == Some(Jump)
                        {
                            Some(jump_vz)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                plans[slot] = ShotReboundMotorPlan {
                    target_xy: [tx, ty],
                    tempo: reb_spd_scale,
                    facing_rad,
                    prefer_box_out_pose: !is_off,
                    rebound_jump_vz,
                };
            }
        }
        plans
    }
}

#[cfg(test)]
mod potential_field_tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::harness::BeliefSlot;
    use crate::physics::CourtGeometry;

    fn make_actor(x: f64, y: f64, vx: f64, vy: f64) -> BeliefSlot {
        BeliefSlot {
            pos_xy: [x, y],
            vel_xy: [vx, vy],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: 0.0,
            staleness_ticks: 0,
            visible: true,
            active: true,
            has_ball: false,
            dribble_gathered: false,
            action_cue: PlayerActionState::Idle as u8,
            signal_cue: PublicCue::None as u8,
            signal_target_slot: 0xFF,
        }
    }

    #[test]
    fn test_potential_field_tipoff_cluster_advances_forward_without_backcourt_retreat() {
        // Reproduces exact opening tip-off geometry: handler s2 and jumper s4 are ahead (+X)
        // of off-ball teammates s0/s1/s3 whose L3 tactical slots are in the frontcourt (+X).
        // Physical avoidance must steer tangentially around teammates — NEVER push them backward (-X).
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 2;
        belief.actors[0] = make_actor(-2.9, 0.0, 0.0, 0.0);
        belief.actors[1] = make_actor(-2.1, -0.6, 0.0, 0.0);
        belief.actors[2] = make_actor(-1.9, -1.0, 1.5, -0.3);
        belief.actors[2].has_ball = true;
        belief.actors[3] = make_actor(-3.5, -1.8, 0.0, 0.0);
        belief.actors[4] = make_actor(-0.7, 0.0, 1.0, 0.0);

        let targets = [
            (0usize, [6.3, 4.0]),
            (1usize, [12.8, 7.0]),
            (3usize, [12.8, -7.0]),
        ];
        for (slot, raw_tgt) in targets {
            let my_xy = belief.actors[slot].pos_xy;
            let (adj, _) = apply_local_potential_field(
                &belief,
                slot,
                0,
                0,
                IntentKind::Relocate,
                0xFF,
                1.0,
                false,
                false,
                false,
                false,
                7.5,
                raw_tgt,
            );
            assert!(
                adj[0] > my_xy[0] + 0.5,
                "tip-off off-ball slot {slot} at {my_xy:?} targeting frontcourt {raw_tgt:?} must advance +X, not retreat: got {adj:?}"
            );
        }
    }

    #[test]
    fn test_potential_field_separates_two_offball_teammates_within_1_2m() {
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(-2.0, -4.0, 0.0, 0.0);
        belief.actors[0].has_ball = true;
        // Two off-ball teammates running parallel in backcourt transition 1.2m apart
        belief.actors[1] = make_actor(-4.0, 0.6, 5.0, 0.0);
        belief.actors[2] = make_actor(-4.0, -0.6, 5.0, 0.0);

        let (t1, p1) = apply_local_potential_field(
            &belief,
            1,
            0,
            0,
            IntentKind::Relocate,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [6.0, 0.6],
        );
        let (t2, p2) = apply_local_potential_field(
            &belief,
            2,
            0,
            0,
            IntentKind::Relocate,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [6.0, -0.6],
        );
        assert!(
            p1 && p2,
            "both crowded teammates must receive repulsive perturbation"
        );
        assert!(
            t1[1] > 0.9 && t2[1] < -0.9,
            "teammates must fan out away from each other: t1={t1:?}, t2={t2:?}"
        );
    }

    #[test]
    fn test_potential_field_clears_offball_from_attack_rim_corridor() {
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(5.0, 0.0, 4.5, 0.0);
        belief.actors[0].has_ball = true;
        belief.actors[0].signal_cue = PublicCue::AttackRim as u8;
        // Off-ball teammate standing 2.5m directly in front of handler (0.4m off centerline)
        belief.actors[1] = make_actor(7.5, 0.4, 0.0, 0.0);

        let (adj, perturbed) = apply_local_potential_field(
            &belief,
            1,
            0,
            0,
            IntentKind::HoldSpace,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [7.5, 0.4],
        );
        assert!(
            perturbed,
            "teammate in drive corridor must be cleared laterally"
        );
        assert!(
            adj[1] > 1.2,
            "teammate at y=+0.4 in +x drive corridor must clear toward +y, got {adj:?}"
        );
    }

    #[test]
    fn test_potential_field_exempts_screener_from_repulsion() {
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(6.0, 0.0, 0.0, 0.0);
        belief.actors[0].has_ball = true;
        // Screener approaching within 1.1m of handler
        belief.actors[4] = make_actor(6.9, 0.6, -2.0, -1.0);
        let raw = [6.6, 0.5];

        let (adj, perturbed) = apply_local_potential_field(
            &belief,
            4,
            0,
            0,
            IntentKind::SetScreen,
            0,
            1.0,
            false,
            true,
            false,
            false,
            7.5,
            raw,
        );
        assert!(
            !perturbed,
            "avoidance_exempt screener must NOT be perturbed"
        );
        assert_eq!(adj, raw);
    }

    #[test]
    fn test_potential_field_call_screen_handler_not_repelled_by_incoming_screener() {
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(6.0, 0.0, 0.0, 0.0);
        belief.actors[0].has_ball = true;
        // Called screener (slot 4) sprinting toward handler at 0.94m (not yet holding SetScreen)
        belief.actors[4] = make_actor(6.8, 0.5, -3.5, -2.0);
        belief.actors[4].action_cue = PlayerActionState::Sprint as u8;
        let raw = [6.1, 0.1];

        let (adj, perturbed) = apply_local_potential_field(
            &belief,
            0,
            0,
            0,
            IntentKind::CallScreen,
            4,
            1.0,
            true,
            false,
            false,
            false,
            7.5,
            raw,
        );
        assert!(
            !perturbed,
            "CallScreen handler must NOT be repelled by their incoming target_slot screener"
        );
        assert_eq!(adj, raw);
    }

    #[test]
    fn test_potential_field_home_away_180_rotation_symmetry() {
        // Case A: perp == 0 off-center drive corridor clearing
        let mut b_home = WorldBelief::default();
        b_home.ball.owner_slot = 0;
        b_home.actors[0] = make_actor(4.0, 2.0, 4.5, 0.0);
        b_home.actors[0].has_ball = true;
        b_home.actors[0].signal_cue = PublicCue::AttackRim as u8;
        b_home.actors[1] = make_actor(6.5, 2.0, 0.0, 0.0);

        let mut b_away = WorldBelief::default();
        b_away.ball.owner_slot = 5;
        b_away.actors[5] = make_actor(-4.0, -2.0, -4.5, 0.0);
        b_away.actors[5].has_ball = true;
        b_away.actors[5].signal_cue = PublicCue::AttackRim as u8;
        b_away.actors[6] = make_actor(-6.5, -2.0, 0.0, 0.0);

        let (adj_h, ph) = apply_local_potential_field(
            &b_home,
            1,
            0,
            0,
            IntentKind::HoldSpace,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [6.5, 2.0],
        );
        let (adj_a, pa) = apply_local_potential_field(
            &b_away,
            6,
            1,
            1,
            IntentKind::HoldSpace,
            0xFF,
            -1.0,
            false,
            false,
            false,
            false,
            7.5,
            [-6.5, -2.0],
        );
        assert!(
            ph && pa,
            "both Home and Away off-ball players must clear corridor"
        );
        assert!(
            (adj_a[0] + adj_h[0]).abs() < 1e-9 && (adj_a[1] + adj_h[1]).abs() < 1e-9,
            "perp==0 drive corridor clearing must be 180-deg symmetric: home={adj_h:?}, away={adj_a:?}"
        );

        // Case B: identical-coordinate overlap (d == 0)
        let mut o_home = WorldBelief::default();
        o_home.ball.owner_slot = 0;
        o_home.actors[0] = make_actor(-2.0, -4.0, 0.0, 0.0);
        o_home.actors[0].has_ball = true;
        o_home.actors[1] = make_actor(3.0, 1.5, 0.0, 0.0);
        o_home.actors[2] = make_actor(3.0, 1.5, 0.0, 0.0);

        let mut o_away = WorldBelief::default();
        o_away.ball.owner_slot = 5;
        o_away.actors[5] = make_actor(2.0, 4.0, 0.0, 0.0);
        o_away.actors[5].has_ball = true;
        o_away.actors[6] = make_actor(-3.0, -1.5, 0.0, 0.0);
        o_away.actors[7] = make_actor(-3.0, -1.5, 0.0, 0.0);

        let (ov_h, oph) = apply_local_potential_field(
            &o_home,
            2,
            0,
            0,
            IntentKind::HoldSpace,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [3.0, 1.5],
        );
        let (ov_a, opa) = apply_local_potential_field(
            &o_away,
            7,
            1,
            1,
            IntentKind::HoldSpace,
            0xFF,
            -1.0,
            false,
            false,
            false,
            false,
            7.5,
            [-3.0, -1.5],
        );
        assert!(oph && opa, "both overlapping teammates must separate");
        assert!(
            (ov_a[0] + ov_h[0]).abs() < 1e-9 && (ov_a[1] + ov_h[1]).abs() < 1e-9,
            "identical-coordinate overlap tie-breaker must be 180-deg symmetric: home={ov_h:?}, away={ov_a:?}"
        );
    }

    #[test]
    fn test_potential_field_zero_perturbation_for_well_spaced_shooter() {
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(5.5, 0.0, 0.5, 0.0);
        belief.actors[0].has_ball = true;
        // Stationary corner shooter > 5m from all teammates and outside drive corridor
        belief.actors[1] = make_actor(11.5, 6.2, 0.0, 0.0);
        let raw = [11.5, 6.2];

        let (adj, perturbed) = apply_local_potential_field(
            &belief,
            1,
            0,
            0,
            IntentKind::HoldSpace,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            raw,
        );
        assert!(
            !perturbed,
            "well-spaced shooter must receive zero perturbation"
        );
        assert_eq!(adj, raw);
    }

    #[test]
    fn test_potential_field_stays_inbounds_after_feasibility_projection() {
        let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_actor(11.5, bounds.max_y - 1.0, 0.0, 0.0);
        belief.actors[0].has_ball = true;
        // Off-ball teammate right next to sideline being pushed outward by nearby teammate
        belief.actors[1] = make_actor(11.5, bounds.max_y - 0.1, 0.0, 0.0);

        let (pot_xy, perturbed) = apply_local_potential_field(
            &belief,
            1,
            0,
            0,
            IntentKind::HoldSpace,
            0xFF,
            1.0,
            false,
            false,
            false,
            false,
            7.5,
            [11.5, bounds.max_y - 0.1],
        );
        assert!(perturbed);
        let (proj_xy, _) = feasibility::project_nav_target(
            &geom,
            [11.5, bounds.max_y - 0.1],
            [0.0, 0.0],
            pot_xy,
            8.0,
            0.85,
            0.42,
        );
        assert!(
            proj_xy[0] >= bounds.min_x
                && proj_xy[0] <= bounds.max_x
                && proj_xy[1] >= bounds.min_y
                && proj_xy[1] <= bounds.max_y,
            "projected target must stay strictly inbounds: {proj_xy:?} vs {bounds:?}"
        );
    }

    #[test]
    fn test_off_ball_def_face_target_ball_you_man_keeps_both_in_fov_when_collinear() {
        let my_xy = [13.35, -2.72];
        let ball_xy = [13.05, 6.80];
        let mut man = make_actor(12.35, -7.22, 0.0, 0.0);
        man.visible = true;
        man.staleness_ticks = 0;

        let tgt = off_ball_def_face_target(my_xy, ball_xy, Some(&man));
        let facing = libm::atan2(tgt[1] - my_xy[1], tgt[0] - my_xy[0]);
        let ang_ball = libm::atan2(ball_xy[1] - my_xy[1], ball_xy[0] - my_xy[0]);
        let ang_man = libm::atan2(man.pos_xy[1] - my_xy[1], man.pos_xy[0] - my_xy[0]);
        let wrap = |a: f64| {
            let mut d = a % (2.0 * core::f64::consts::PI);
            if d > core::f64::consts::PI {
                d -= 2.0 * core::f64::consts::PI;
            } else if d < -core::f64::consts::PI {
                d += 2.0 * core::f64::consts::PI;
            }
            libm::fabs(d)
        };
        let err_ball = wrap(ang_ball - facing);
        let err_man = wrap(ang_man - facing);
        // Both ball and man must stay well inside minimum half_fov_rad (~1.60 rad)
        assert!(err_ball < 1.58, "ball err {err_ball} must be inside FOV");
        assert!(err_man < 1.58, "man err {err_man} must be inside FOV");
    }

    #[test]
    fn test_off_ball_def_face_target_active_perception_scans_when_man_lost() {
        let my_xy = [13.35, -2.72];
        let ball_xy = [13.05, 6.80];
        let mut man = make_actor(12.35, -7.22, 0.0, 0.0);
        man.visible = false;
        man.staleness_ticks = 3;

        let tgt = off_ball_def_face_target(my_xy, ball_xy, Some(&man));
        assert_eq!(
            tgt, man.pos_xy,
            "must immediately check last-known matchup position"
        );

        man.staleness_ticks = 10;
        let sweep = off_ball_def_face_target(my_xy, ball_xy, Some(&man));
        // Should look away from the ball into the unseen hemisphere
        let dot_ball = (sweep[0] - my_xy[0]) * (ball_xy[0] - my_xy[0])
            + (sweep[1] - my_xy[1]) * (ball_xy[1] - my_xy[1]);
        assert!(
            dot_ball < 0.0,
            "deep stale scan phase 0 must sweep opposite the ball"
        );

        man.staleness_ticks = 12;
        let sweep_ball = off_ball_def_face_target(my_xy, ball_xy, Some(&man));
        let dot_ball_phase1 = (sweep_ball[0] - my_xy[0]) * (ball_xy[0] - my_xy[0])
            + (sweep_ball[1] - my_xy[1]) * (ball_xy[1] - my_xy[1]);
        assert!(
            dot_ball_phase1 > 0.0,
            "deep stale scan phase 1 must sweep back toward the ball/frontcourt hemisphere"
        );
    }

    #[test]
    fn test_off_ball_def_face_target_180_deg_symmetric() {
        let my_h = [12.8, -2.5];
        let ball_h = [12.5, 6.5];
        let mut man_h = make_actor(12.0, -7.0, 0.0, 0.0);
        man_h.visible = true;

        let my_a = [-my_h[0], -my_h[1]];
        let ball_a = [-ball_h[0], -ball_h[1]];
        let mut man_a = make_actor(-man_h.pos_xy[0], -man_h.pos_xy[1], 0.0, 0.0);
        man_a.visible = true;

        for stale in [0u16, 3, 7, 10, 12, 15, 18] {
            man_h.staleness_ticks = stale;
            man_a.staleness_ticks = stale;
            man_h.visible = stale == 0;
            man_a.visible = stale == 0;
            let th = off_ball_def_face_target(my_h, ball_h, Some(&man_h));
            let ta = off_ball_def_face_target(my_a, ball_a, Some(&man_a));
            assert!(
                (th[0] + ta[0]).abs() < 1e-9 && (th[1] + ta[1]).abs() < 1e-9,
                "stale={stale} must be 180-deg symmetric: h={th:?}, a={ta:?}"
            );
        }
    }
}
