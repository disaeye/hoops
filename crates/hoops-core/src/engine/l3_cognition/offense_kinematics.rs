// 进攻运动学与空间分离：无球跑位目标、剧本动作几何与队友速度级分离。

use crate::engine::{physics::NavigationVelocity, SimulationEngine};
use crate::execution_hooks;
use crate::physics::CcdActor;
use crate::tactics::{
    compute_drive_and_react_relocation, compute_offball_screen_read,
    evaluate_spacing_potential_field, resolve_anchor_coord, resolve_safe_playbook_action,
};
use crate::{config_ir::*, enums::*, state::*};

pub(in crate::engine) struct OffenseTargetContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) p_pos: usize,
    pub(in crate::engine) roster_idx: u8,
    pub(in crate::engine) snap: &'a CompiledPlayerSnapshot,
    pub(in crate::engine) is_handler: bool,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) handler_def_xy: (f64, f64),
    pub(in crate::engine) my_def_xy: (f64, f64),
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) pb_opt: Option<&'a CompiledPlaybook>,
    pub(in crate::engine) phase_opt: Option<&'a CompiledPlayPhase>,
    pub(in crate::engine) paint_occupied: bool,
    pub(in crate::engine) active_cutter_count: usize,
    pub(in crate::engine) observed_pnr_cov: Option<PnrCoverageKind>,
    pub(in crate::engine) active_ball_screen: Option<(usize, usize)>,
    pub(in crate::engine) offball_screens: &'a [crate::engine::OffBallScreen],
    pub(in crate::engine) action_v2_opt: Option<CompiledActionV2>,
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) def_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) def_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
}

pub(in crate::engine) struct OffenseTailContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) p_pos: usize,
    pub(in crate::engine) snap: &'a CompiledPlayerSnapshot,
    pub(in crate::engine) is_handler: bool,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) my_def_xy: (f64, f64),
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) paint_occupied: bool,
    pub(in crate::engine) active_cutter_count: usize,
    pub(in crate::engine) observed_pnr_cov: Option<PnrCoverageKind>,
    pub(in crate::engine) offball_screens: &'a [crate::engine::OffBallScreen],
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) def_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) def_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) akind: u8,
    pub(in crate::engine) act: (u8, u8, u8, u8, f64, f64, f64),
    pub(in crate::engine) anchor_xy: (f64, f64),
    pub(in crate::engine) bounds: crate::physics::PlayableBounds,
    pub(in crate::engine) graph_screen_role_count: usize,
    pub(in crate::engine) graph_screen_roles: [(usize, usize); 5],
    pub(in crate::engine) is_ghost_screen: bool,
    pub(in crate::engine) is_gortat_seal: bool,
    pub(in crate::engine) is_zone_high_low: bool,
    pub(in crate::engine) pr: &'a PlayerRuntimeState,
    pub(in crate::engine) px: f64,
    pub(in crate::engine) py: f64,
    pub(in crate::engine) role_idx: usize,
    pub(in crate::engine) screen_angle_rad: Option<f64>,
    pub(in crate::engine) target_pos: usize,
    pub(in crate::engine) target_xy: (f64, f64),
    pub(in crate::engine) tempo: f64,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct OffenseKinematicTarget {
    pub(in crate::engine) x_m: f64,
    pub(in crate::engine) y_m: f64,
    pub(in crate::engine) action: Option<PlayerActionState>,
    pub(in crate::engine) tempo: f64,
    pub(in crate::engine) cut_trigger: Option<(u8, u8, i8)>,
    /// Play-handoff policy rejection to feed the first-rejection audit. It never
    /// changes the kinematic target itself, so it rides on the result instead of a
    /// `&Cell` side channel.
    pub(in crate::engine) handoff_error: Option<execution_hooks::DecisionError>,
}

impl OffenseKinematicTarget {
    pub(in crate::engine) const fn new(
        x_m: f64,
        y_m: f64,
        action: Option<PlayerActionState>,
        tempo: f64,
        cut_trigger: Option<(u8, u8, i8)>,
    ) -> Self {
        Self {
            x_m,
            y_m,
            action,
            tempo,
            cut_trigger,
            handoff_error: None,
        }
    }
}

pub(in crate::engine) struct TargetSeparationContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) handler_pos: Option<usize>,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) is_screen_or_dho: &'a [bool; 5],
    pub(in crate::engine) must_exit_paint: &'a [bool; 5],
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) in_frontcourt: bool,
}

/// 10-bit compact bitmask over the `C(5, 2) = 10` unordered offensive teammate pairs `(i, j)`.
/// Used to exempt intentional close-quarters actions (ball screens, DHOs, off-ball screens)
/// from soft teammate separation without disabling physical CCD collision resolution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::engine) struct ActiveTeammatePairs(pub u16);

impl ActiveTeammatePairs {
    pub const EMPTY: Self = Self(0);

    #[inline]
    fn bit(a: usize, b: usize) -> u16 {
        if a >= 5 || b >= 5 || a == b {
            return 0;
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        // Row offsets for lo = 0..4: 0, 4, 7, 9
        const ROW_OFFSET: [usize; 4] = [0, 4, 7, 9];
        let idx = ROW_OFFSET[lo] + (hi - lo - 1);
        1u16 << idx
    }

    #[inline]
    pub fn insert(&mut self, a: usize, b: usize) {
        self.0 |= Self::bit(a, b);
    }

    #[inline]
    pub fn contains(&self, a: usize, b: usize) -> bool {
        let b_mask = Self::bit(a, b);
        b_mask != 0 && (self.0 & b_mask) != 0
    }
}

/// 进攻目标间距（米）：普通队友目标之间至少保持该距离
const OFF_TARGET_MIN_SEP_M: f64 = 2.5;
/// 掩护 / 递手参与者在目标层面的最小间距（持球人借掩护时仍留在分离半径之外）
pub(in crate::engine) const OFF_SCREEN_PAIR_MIN_SEP_M: f64 = 1.95;
/// 进攻球员速度级分离半径与预测视界
const OFF_SEPARATION_RADIUS_M: f64 = 2.0;
const OFF_SEPARATION_HORIZON_S: f64 = 0.5;
const OFF_SEPARATION_MIN_TIME_S: f64 = 0.25;
/// 分离时的最低可动速度与相对原速度上限的放大系数
const OFF_SEPARATION_MIN_BURST_M_S: f64 = 2.5;
const OFF_SEPARATION_SPEED_SCALE: f64 = 1.12;

/// Separation response for one pair of teammates, kept in velocity space. A
/// requested separation is shared only by players allowed to yield. If a
/// boundary consumes one player's outward correction, try the remaining
/// separation on the teammate instead; whatever the pair still cannot steer
/// apart is turned into braking along each player's current motion, so a
/// runner pinned to the sideline by a teammate slows down instead of holding
/// speed into the contact. Per-tick braking cap (m/s).
const SEPARATION_BRAKE_PER_TICK_M_S: f64 = 1.0;

fn spacing_pair_response(
    (nav_i, nav_j): (NavigationVelocity, NavigationVelocity),
    (v_i, v_j): ((f64, f64), (f64, f64)),
    (ux, uy): (f64, f64),
    needed: f64,
    (w_i, w_j): (f64, f64),
) -> ((f64, f64), (f64, f64)) {
    let i_wants = (-ux * needed * w_i, -uy * needed * w_i);
    let j_wants = (ux * needed * w_j, uy * needed * w_j);
    let i = nav_i.spacing_delta(v_i, i_wants);
    let j = nav_j.spacing_delta(v_j, j_wants);
    let i_short = ((i.0 - i_wants.0) * ux + (i.1 - i_wants.1) * uy).max(0.0);
    let j_short = ((j_wants.0 - j.0) * ux + (j_wants.1 - j.1) * uy).max(0.0);
    let i = if w_i > 0.0 && j_short > 0.0 {
        nav_i.spacing_delta(v_i, (i.0 - ux * j_short, i.1 - uy * j_short))
    } else {
        i
    };
    let j = if w_j > 0.0 && i_short > 0.0 {
        nav_j.spacing_delta(v_j, (j.0 + ux * i_short, j.1 + uy * i_short))
    } else {
        j
    };
    let achieved = (j.0 - i.0) * ux + (j.1 - i.1) * uy;
    let unmet = needed - achieved;
    let brake = |v: (f64, f64), share: f64| -> (f64, f64) {
        let speed = libm::hypot(v.0, v.1);
        if share <= 0.0 || unmet <= 0.0 || speed <= 1.0e-3 {
            return (0.0, 0.0);
        }
        let amount = (unmet * share / (w_i + w_j))
            .min(SEPARATION_BRAKE_PER_TICK_M_S)
            .min(speed);
        (-v.0 / speed * amount, -v.1 / speed * amount)
    };
    let bi = brake(v_i, w_i);
    let bj = brake(v_j, w_j);
    ((i.0 + bi.0, i.1 + bi.1), (j.0 + bj.0, j.1 + bj.1))
}

/// 进攻球员单拍运动计划：`(目标 x, 目标 y, 动作状态, 速度节拍, 是否冲刺)`
pub(in crate::engine) type OffensePlan = (f64, f64, Option<PlayerActionState>, f64, bool);

impl SimulationEngine {
    /// 把点 `(x, y)` 推到以 `(cx, cy)` 为圆心、半径 `radius` 的圆外，已在圆外时原样返回
    #[inline]
    fn push_outside_radius(x: f64, y: f64, cx: f64, cy: f64, radius: f64) -> (f64, f64) {
        let dx = x - cx;
        let dy = y - cy;
        let d = libm::hypot(dx, dy);
        if d >= radius {
            return (x, y);
        }
        if d > 1.0e-6 {
            (cx + dx / d * radius, cy + dy / d * radius)
        } else {
            (cx + radius, cy)
        }
    }

    /// 进攻目标分离：普通队友目标之间至少 `OFF_TARGET_MIN_SEP_M`，掩护 / 递手参与者之间至少
    /// `OFF_SCREEN_PAIR_MIN_SEP_M`；接球落点不可被队形挤走，其次保护持球人与掩护。
    #[allow(clippy::too_many_arguments)]
    /// Return the nearest legal inbounds point outside the offensive 3-second paint footprint.
    pub(in crate::engine) fn nearest_paint_exit_target(
        geom: &crate::physics::CourtGeometry,
        px: f64,
        py: f64,
        attack_dir: f64,
        rim_x: f64,
    ) -> (f64, f64) {
        let nav = geom.inbounds_nav_bounds(0.85);
        let side_sign = if py >= 0.0 { 1.0 } else { -1.0 };
        let lat = nav.clamp(px, side_sign * (geom.paint_width_m * 0.5 + 1.05));
        let front = nav.clamp(rim_x - attack_dir * (geom.paint_length_m + 0.95), py);
        if libm::hypot(front.0 - px, front.1 - py) < libm::hypot(lat.0 - px, lat.1 - py) {
            front
        } else {
            lat
        }
    }

    pub(in crate::engine) fn separate_offensive_targets(
        &self,
        ctx: TargetSeparationContext<'_>,
        plans: &mut [Option<OffensePlan>; 10],
    ) {
        let TargetSeparationContext {
            off_idx,
            handler_pos,
            receiver_pos,
            is_screen_or_dho,
            must_exit_paint,
            off_xy,
            off_active,
            attack_dir,
            in_frontcourt,
        } = ctx;
        let rim_x = self.geom.rim_xy(attack_dir).0;
        let bounds = self.geom.inbounds_nav_bounds(0.85);
        let inside = |x: f64, y: f64, exit_paint: bool| {
            let (mut cx, mut cy) = bounds.clamp(x, y);
            if in_frontcourt {
                cx = if attack_dir > 0.0 {
                    cx.max(1.35)
                } else {
                    cx.min(-1.35)
                };
            }
            if exit_paint
                && self
                    .geom
                    .footprint_intersects_paint(cx, cy, attack_dir, 0.0, 0.40)
            {
                (cx, cy) = Self::nearest_paint_exit_target(&self.geom, cx, cy, attack_dir, rim_x);
            }
            (cx, cy)
        };
        let priority = |p: usize| {
            if must_exit_paint[p] || receiver_pos == Some(p) || handler_pos == Some(p) {
                0
            } else if is_screen_or_dho[p] {
                1
            } else {
                2
            }
        };
        for _pass in 0..3 {
            let mut moved = false;
            for a in 0..5 {
                if !off_active[a] {
                    continue;
                }
                let sa = off_idx * 5 + a;
                for b in (a + 1)..5 {
                    if !off_active[b] {
                        continue;
                    }
                    let sb = off_idx * 5 + b;
                    let (Some(pa), Some(pb)) = (plans[sa], plans[sb]) else {
                        continue;
                    };
                    let min_sep = if is_screen_or_dho[a] && is_screen_or_dho[b] {
                        OFF_SCREEN_PAIR_MIN_SEP_M
                    } else {
                        OFF_TARGET_MIN_SEP_M
                    };
                    let td = libm::hypot(pb.0 - pa.0, pb.1 - pa.1);
                    let cd = libm::hypot(off_xy[b].0 - off_xy[a].0, off_xy[b].1 - off_xy[a].1);
                    if td >= min_sep && !(cd < 2.1 && td < min_sep + 0.3) {
                        continue;
                    }
                    let move_b = if receiver_pos == Some(b) || must_exit_paint[b] {
                        false
                    } else if receiver_pos == Some(a) || must_exit_paint[a] {
                        true
                    } else {
                        priority(a) <= priority(b)
                    };
                    let dst_pos = if move_b { b } else { a };
                    let (src, dst_slot) = if move_b { (pa, sb) } else { (pb, sa) };
                    let dst = plans[dst_slot].unwrap();
                    let mut vx = dst.0 - src.0;
                    let mut vy = dst.1 - src.1;
                    let vn = libm::hypot(vx, vy);
                    if vn < 0.25 {
                        vx = -attack_dir * 0.45;
                        vy = if ((a + b) & 1) == 0 { 1.0 } else { -1.0 };
                    } else {
                        vx /= vn;
                        vy /= vn;
                    }
                    let reach = min_sep + 0.15;
                    let (mut cx, mut cy) = inside(
                        src.0 + vx * reach,
                        src.1 + vy * reach,
                        must_exit_paint[dst_pos],
                    );
                    if libm::hypot(cx - src.0, cy - src.1) < min_sep {
                        // 被边界挡住时改沿指向场内的切向退出
                        let (mut tx, mut ty) = (-vy, vx);
                        if tx * attack_dir > 0.0 {
                            tx = -tx;
                            ty = -ty;
                        }
                        let (ox, oy) = inside(
                            src.0 + tx * reach,
                            src.1 + ty * reach,
                            must_exit_paint[dst_pos],
                        );
                        if libm::hypot(ox - src.0, oy - src.1) > libm::hypot(cx - src.0, cy - src.1)
                        {
                            cx = ox;
                            cy = oy;
                        }
                    }
                    if let Some(ref mut d_plan) = plans[dst_slot] {
                        d_plan.0 = cx;
                        d_plan.1 = cy;
                    }
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }

    /// 进攻球员速度级分离：对当前距离或 0.5 s 预测最近距离小于 2.0 m 的队友对施加分离速度。
    /// 接球者保留来球落点；掩护者与紧急退三秒球员不让路；持球人只对设掩护者/退区者让路；
    /// `exempt_pairs` 中的主动配合队友对（挡拆、手递手、无球掩护）豁免软排斥。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn enforce_offensive_separation(
        &mut self,
        off_idx: usize,
        handler_pos: Option<usize>,
        receiver_pos: Option<usize>,
        holding_screen: &[bool; 5],
        must_exit_paint: &[bool; 5],
        exempt_pairs: ActiveTeammatePairs,
        caps: &[f64; 5],
        navigation: &[NavigationVelocity; 5],
        actors: &mut [CcdActor],
        actor_idx: &[usize; 5],
    ) {
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let mut pos = [(0.0_f64, 0.0_f64); 5];
        let mut vel = [(0.0_f64, 0.0_f64); 5];
        let mut active = [false; 5];
        for p in 0..5 {
            let r = lineup[p];
            if r != ROSTER_IDX_NONE && actor_idx[p] != usize::MAX {
                active[p] = true;
                let pl = &self.state.players[usize::from(r)];
                pos[p] = (pl.x_m, pl.y_m);
                vel[p] = (pl.vx_m_s, pl.vy_m_s);
            }
        }
        for _pass in 0..3 {
            let mut corr = [(0.0_f64, 0.0_f64); 5];
            for i in 0..5 {
                if !active[i] {
                    continue;
                }
                for j in (i + 1)..5 {
                    if !active[j] || exempt_pairs.contains(i, j) {
                        continue;
                    }
                    let (hold_i, hold_j) = (
                        holding_screen[i] || receiver_pos == Some(i) || must_exit_paint[i],
                        holding_screen[j] || receiver_pos == Some(j) || must_exit_paint[j],
                    );
                    if hold_i && hold_j {
                        continue;
                    }
                    let (h_i, h_j) = (handler_pos == Some(i), handler_pos == Some(j));
                    let (w_i, w_j) = if hold_i {
                        (0.0, 1.0)
                    } else if hold_j {
                        (1.0, 0.0)
                    } else if h_i {
                        (0.0, 1.0)
                    } else if h_j {
                        (1.0, 0.0)
                    } else {
                        (0.5, 0.5)
                    };
                    let rx = pos[j].0 - pos[i].0;
                    let ry = pos[j].1 - pos[i].1;
                    let vrx = vel[j].0 - vel[i].0;
                    let vry = vel[j].1 - vel[i].1;
                    let vv = vrx * vrx + vry * vry;
                    let t_star = if vv > 1.0e-9 {
                        (-(rx * vrx + ry * vry) / vv).clamp(0.0, OFF_SEPARATION_HORIZON_S)
                    } else {
                        0.0
                    };
                    let cx = rx + vrx * t_star;
                    let cy = ry + vry * t_star;
                    let d_pred = libm::hypot(cx, cy);
                    if d_pred >= OFF_SEPARATION_RADIUS_M {
                        continue;
                    }
                    let needed =
                        (OFF_SEPARATION_RADIUS_M - d_pred) / t_star.max(OFF_SEPARATION_MIN_TIME_S);
                    let (ux, uy) = if d_pred > 1.0e-6 {
                        (cx / d_pred, cy / d_pred)
                    } else {
                        let d = libm::hypot(rx, ry);
                        if d > 1.0e-6 {
                            (rx / d, ry / d)
                        } else if i < j {
                            (1.0, 0.0)
                        } else {
                            (-1.0, 0.0)
                        }
                    };
                    let pair_base = |p: usize| (vel[p].0 + corr[p].0, vel[p].1 + corr[p].1);
                    let (di, dj) = spacing_pair_response(
                        (navigation[i], navigation[j]),
                        (pair_base(i), pair_base(j)),
                        (ux, uy),
                        needed,
                        (w_i, w_j),
                    );
                    corr[i].0 += di.0;
                    corr[i].1 += di.1;
                    corr[j].0 += dj.0;
                    corr[j].1 += dj.1;
                }
            }
            let mut any = false;
            for p in 0..5 {
                if active[p] && (corr[p].0 != 0.0 || corr[p].1 != 0.0) {
                    vel[p].0 += corr[p].0;
                    vel[p].1 += corr[p].1;
                    any = true;
                }
            }
            if !any {
                break;
            }
        }
        for p in 0..5 {
            if !active[p] {
                continue;
            }
            let sp = libm::hypot(vel[p].0, vel[p].1);
            let cap = (caps[p] * OFF_SEPARATION_SPEED_SCALE).max(OFF_SEPARATION_MIN_BURST_M_S);
            if sp > cap {
                let k = cap / sp;
                vel[p].0 *= k;
                vel[p].1 *= k;
            }
            let pl = &mut self.state.players[usize::from(lineup[p])];
            pl.vx_m_s = vel[p].0;
            pl.vy_m_s = vel[p].1;
            let a = &mut actors[actor_idx[p]];
            a.vx = vel[p].0;
            a.vy = vel[p].1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Speed factor for the ball handler's backcourt advance when no fast-break
    /// window is open (made-basket inbound, dead-ball restart): the guard walks
    /// the ball up (NBA ≈ 3.5–4.5 s to half court) instead of sprinting. A live
    /// transition (steal / rebound) keeps the full push speed.
    pub(in crate::engine) const WALK_UP_ADVANCE_SPEED_FACTOR: f64 = 0.42;

    pub(in crate::engine) fn compute_offense_kinematic_target(
        &self,
        ctx: OffenseTargetContext<'_>,
    ) -> OffenseKinematicTarget {
        let OffenseTargetContext {
            off_idx,
            p_pos,
            roster_idx: r,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            handler_def_xy,
            my_def_xy,
            handler_is_driving,
            pb_opt,
            phase_opt,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens,
            action_v2_opt,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
        } = ctx;
        let pr = &self.state.players[r as usize];
        let px = pr.x_m;
        let py = pr.y_m;
        let role_idx = self.state.slot_bindings[off_idx].role_for_slot_or_default(p_pos);
        let in_trans = self.state.transition_window_ds[off_idx] > 0;

        // The screen roles of the play node that is currently active. In a V2
        // graph these come from the node's actions; in a V1 playbook they come
        // from the phase's action tuples. Secondary (stagger) screens are the
        // screeners that share a target with an earlier screener.
        let mut graph_screen_roles: [(usize, usize); 5] = [(0, 0); 5];
        let mut graph_screen_role_count = 0usize;
        if let Some(node) = self.active_play_graph_node(off_idx) {
            for (role, action) in node.actions.iter().enumerate() {
                if matches!(
                    action.action_kind,
                    PlayActionKindV2::SetScreen | PlayActionKindV2::GhostScreen
                ) && graph_screen_role_count < graph_screen_roles.len()
                {
                    graph_screen_roles[graph_screen_role_count] =
                        (role, usize::from(action.target_role).min(4));
                    graph_screen_role_count += 1;
                }
            }
        } else if let Some(phase) = phase_opt {
            for (role, action) in phase.actions.iter().enumerate() {
                if action.0 == PlayActionKindV2::SetScreen as u8
                    && graph_screen_role_count < graph_screen_roles.len()
                {
                    graph_screen_roles[graph_screen_role_count] =
                        (role, usize::from(action.3).min(4));
                    graph_screen_role_count += 1;
                }
            }
        }

        // 传球飞行中的接球人走向传球落点并停下接球：落点在出手瞬间固定，
        // 球飞向该点、接球人也走到该点，两者必然收敛（否则球会落在其身后，
        // 依 NBA Rule 8 §II-3 / FIBA Art. 23.2.1 归责为传球方失误）。
        if let Some(pass) = self.state.ball.pass_ctx {
            if let Some(receiver_slot) = CourtSlot::from_team_pos(off_idx, p_pos) {
                if pass.target_slot == receiver_slot && pass.passer_slot != receiver_slot {
                    let land = pass.target_pos_m;
                    let def_idx = 1 - off_idx;
                    let nearest_def_d = self.state.team_states[def_idx]
                        .active_lineup_slots
                        .iter()
                        .filter(|&&dr| dr != ROSTER_IDX_NONE)
                        .map(|&dr| {
                            let dp = &self.state.players[usize::from(dr)];
                            libm::hypot(dp.x_m - land[0], dp.y_m - land[1])
                        })
                        .fold(f64::INFINITY, f64::min);
                    let mut goal_x = land[0];
                    let mut goal_y = land[1];
                    // 防守紧逼绕前时主动迎球（Meet the Pass）：沿来球方向前跨卡位截住传球，
                    // 但不把三分线外的空位射手强行往三分线内拽。
                    let land_is_three = self.geom.is_three_pointer(land[0], land[1], attack_dir);
                    if nearest_def_d < 1.55
                        && pass.pass_kind != crate::physics::pass::HANDOFF
                        && pass.pass_kind != crate::physics::pass::LOB
                    {
                        let vx = pass.start_pos_m[0] - land[0];
                        let vy = pass.start_pos_m[1] - land[1];
                        let vlen = libm::hypot(vx, vy);
                        if vlen > 1.5 {
                            let step = 0.50_f64.min(vlen * 0.22);
                            let cand_x = land[0] + (vx / vlen) * step;
                            let cand_y = land[1] + (vy / vlen) * step;
                            if !land_is_three
                                || self.geom.is_three_pointer(cand_x, cand_y, attack_dir)
                            {
                                goal_x = cand_x;
                                goal_y = cand_y;
                            }
                        }
                    }
                    let (cx, cy) = self.geom.inbounds_nav_bounds(0.55).clamp(goal_x, goal_y);
                    let dist_to_goal = libm::hypot(cx - px, cy - py);
                    let urgency = if dist_to_goal > 0.60 || nearest_def_d < 1.55 {
                        0.96
                    } else {
                        0.74
                    };
                    return OffenseKinematicTarget::new(cx, cy, None, urgency, None);
                }
            }
        }

        // 1. Keep a nearby moving option on walk-ups. Find the outlet once from
        // this tick's fixed player snapshot, not from already advanced actors.
        let nav = self.geom.inbounds_nav_bounds(0.85);
        let handler_depth = handler_xy.0 * attack_dir;
        if !is_handler && !in_trans && !in_frontcourt {
            let preferred = (0..5)
                .filter(|&pos| pos != handler_pos_idx && off_active[pos])
                .min_by(|&a, &b| {
                    let cost = |i: usize| {
                        let dx = (off_xy[i].0 - handler_xy.0) * attack_dir;
                        let dy = (off_xy[i].1 - handler_xy.1).abs();
                        (dx - 2.5).abs() + 0.75 * (dy - 2.7).abs()
                    };
                    cost(a).total_cmp(&cost(b)).then_with(|| a.cmp(&b))
                });
            if preferred == Some(p_pos) {
                let y_sign = if handler_xy.1 > 3.8 {
                    -1.0
                } else if handler_xy.1 < -3.8 || py >= handler_xy.1 {
                    1.0
                } else {
                    -1.0
                };
                let depth = handler_depth + 2.6;
                let (x, y) = nav.clamp(depth * attack_dir, handler_xy.1 + 2.7 * y_sign);
                return OffenseKinematicTarget::new(x, y, None, 0.60, None);
            }
        }
        if !in_frontcourt
            || (is_handler
                && (px * attack_dir) < 2.2
                && !(pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0))
        {
            if is_handler {
                let target_y = match phase_opt.filter(|_| !in_frontcourt) {
                    Some(phase) => {
                        let act = action_v2_opt
                            .map(CompiledActionV2::as_legacy_action)
                            .unwrap_or(phase.actions[role_idx]);
                        let mirrored = self.state.play_mirrored[off_idx];
                        let (_, ay) = resolve_anchor_coord(
                            &self.geom, act.1, act.2, act.4, act.5, attack_dir, mirrored,
                        );
                        ay.clamp(-3.2, 3.2)
                    }
                    None => py.clamp(-3.2, 3.2),
                };
                let (cx, cy) = nav.clamp(attack_dir * 4.5, target_y);
                let speed = if in_trans {
                    0.88
                } else {
                    Self::WALK_UP_ADVANCE_SPEED_FACTOR
                };
                return OffenseKinematicTarget::new(cx, cy, None, speed, None);
            }
            if in_trans || (px * attack_dir) < 1.5 {
                let (lx, ly) = match phase_opt.filter(|_| !in_trans) {
                    Some(phase) => {
                        let act = action_v2_opt
                            .map(CompiledActionV2::as_legacy_action)
                            .unwrap_or(phase.actions[role_idx]);
                        let mirrored = self.state.play_mirrored[off_idx];
                        let (ax, ay) = resolve_anchor_coord(
                            &self.geom, act.1, act.2, act.4, act.5, attack_dir, mirrored,
                        );
                        (ax, ay.clamp(-5.2, 5.2))
                    }
                    None => self.transition_lane_target(
                        off_idx,
                        p_pos,
                        handler_pos_idx,
                        handler_xy.1,
                        attack_dir,
                        rim_xy,
                    ),
                };
                let (cx, cy) = nav.clamp(lx, ly);
                let reversing = !in_trans && ((cx - px) * pr.vx_m_s + (cy - py) * pr.vy_m_s) < -0.5;
                return OffenseKinematicTarget::new(
                    cx,
                    cy,
                    if in_trans || reversing {
                        Some(PlayerActionState::Sprint)
                    } else {
                        None
                    },
                    if in_trans {
                        0.90
                    } else if reversing {
                        0.86
                    } else {
                        0.74
                    },
                    None,
                );
            }
        } else if in_trans
            && !is_handler
            && !(pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0)
        {
            let (lx, ly) = self.transition_lane_target(
                off_idx,
                p_pos,
                handler_pos_idx,
                handler_xy.1,
                attack_dir,
                rim_xy,
            );
            let (cx, cy) = nav.clamp(lx, ly);
            return OffenseKinematicTarget::new(
                cx,
                cy,
                Some(PlayerActionState::Sprint),
                0.88,
                None,
            );
        }

        // 2. Active physical drive along dynamic screen/lane target or corridor
        if is_handler && pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0 {
            let has_dyn_tgt = libm::hypot(
                self.state.active_drive_target_xy[0],
                self.state.active_drive_target_xy[1],
            ) > 0.1;
            let (raw_tx, raw_ty, spd_scale) = if has_dyn_tgt {
                let dt = self.state.active_drive_target_xy;
                let s_scale = if self.state.active_drive_corridor == 3 {
                    0.92
                } else {
                    0.98
                };
                (dt[0], dt[1], s_scale)
            } else {
                match self.state.active_drive_corridor {
                    0 => (
                        rim_xy.0 - attack_dir * 1.15,
                        (py + 1.45).clamp(-1.8, 2.3),
                        0.98,
                    ),
                    1 => (
                        rim_xy.0 - attack_dir * 1.15,
                        (py - 1.45).clamp(-2.3, 1.8),
                        0.98,
                    ),
                    2 => (rim_xy.0 - attack_dir * 1.05, py * 0.25, 0.99),
                    _ => (
                        px - attack_dir * 1.65,
                        py + if py >= 0.0 { 0.85 } else { -0.85 },
                        0.92,
                    ),
                }
            };
            let (mut cx, cy) = nav.clamp(raw_tx, raw_ty);
            if in_frontcourt {
                cx = if attack_dir > 0.0 {
                    cx.max(1.35)
                } else {
                    cx.min(-1.35)
                };
            }
            return OffenseKinematicTarget::new(cx, cy, None, spd_scale, None);
        }

        // 3. Playbook phase actions + Read & React + Off-Ball Spacing Field
        let Some(pb) = pb_opt else {
            return OffenseKinematicTarget::new(
                rim_xy.0 - attack_dir * 6.2,
                (p_pos as f64 - 2.0) * 2.8,
                None,
                0.66,
                None,
            );
        };
        let Some(phase) = phase_opt else {
            return OffenseKinematicTarget::new(
                rim_xy.0 - attack_dir * 6.2,
                (p_pos as f64 - 2.0) * 2.8,
                None,
                0.66,
                None,
            );
        };

        let act = action_v2_opt
            .map(CompiledActionV2::as_legacy_action)
            .unwrap_or(phase.actions[role_idx]);
        let screen_angle_rad = action_v2_opt.map(|action| action.screen_angle_rad);
        let action_kind = action_v2_opt.map(|action| action.action_kind);
        // A Ghost Screen is a legal screen that the defender may not switch on:
        // the screener sets the screen but stays out of the defender's path, so
        // the screen only delays the matchup instead of freeing the screener.
        let is_ghost_screen = action_kind == Some(PlayActionKindV2::GhostScreen);
        // A Gortat Seal is a roll that stops short of the rim to seal the
        // help defender's lane instead of going all the way.
        let is_gortat_seal = action_kind == Some(PlayActionKindV2::GortatSeal);
        // A zone high-low action reads the public defense shape: the player
        // takes the high or the low lane depending on where the help is.
        let is_zone_high_low = action_kind == Some(PlayActionKindV2::ZoneHighLow);
        let primary_role = pb.role_priority[0].min(4);
        let (akind, resolved_target) = resolve_safe_playbook_action(
            role_idx as u8,
            act.0,
            act.3,
            primary_role,
            &self.state.slot_bindings[off_idx],
            is_handler,
        );
        let mirrored = self.state.play_mirrored[off_idx];
        let anchor_xy =
            resolve_anchor_coord(&self.geom, act.1, act.2, act.4, act.5, attack_dir, mirrored);
        let tempo = act.6.clamp(0.55, 1.05);
        let bounds = self.geom.inbounds_nav_bounds(0.85);

        if let Some(action) = action_v2_opt.filter(|action| {
            matches!(
                action.action_kind,
                PlayActionKindV2::OffballCut | PlayActionKindV2::Backdoor
            ) && !is_handler
        }) {
            let cut_side = if py >= 0.0 { 1 } else { -1 };
            // A backdoor is the explosive version of an off-ball cut: it attacks
            // the rim behind an overplaying defender instead of relocating.
            let cut_kind = match action.action_kind {
                PlayActionKindV2::Backdoor => 2,
                _ => action.cut_kind,
            };
            return OffenseKinematicTarget::new(
                anchor_xy.0,
                anchor_xy.1,
                None,
                tempo,
                Some((cut_kind, 14, cut_side)),
            );
        }

        // An unassigned target role has no player to aim at: keep the action at the
        // handler instead of folding the open role onto another lineup slot.
        let mut target_pos = match self.bound_role_slot(off_idx, usize::from(resolved_target)) {
            Some(slot) => usize::from(slot),
            None => handler_pos_idx,
        };
        if akind == 2 && active_ball_screen.is_some_and(|(s, _)| s == p_pos) {
            target_pos = handler_pos_idx;
        }
        let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
        let target_xy = if target_r != ROSTER_IDX_NONE {
            (
                self.state.players[target_r as usize].x_m,
                self.state.players[target_r as usize].y_m,
            )
        } else {
            handler_xy
        };

        if akind == 2 {
            let raw_target_role = usize::from(act.3).min(4);
            let on_ball = raw_target_role == usize::from(primary_role)
                || phase.actions[raw_target_role].0 == 1
                || (self.state.ball.owner_slot == Some((off_idx * 5 + target_pos) as u8));
            let assigned = active_ball_screen.is_some_and(|(s, _)| s == p_pos)
                || (!on_ball
                    && offball_screens
                        .iter()
                        .any(|screen| screen.screener_pos == p_pos));
            if !assigned || !self.screen_beneficiary_available(target_r) {
                return OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.66, None);
            }
        }

        // Active stateful off-ball cut execution (Pass&Cut, Backdoor, V-Cut, Curl, Flare)
        if !is_handler
            && pr.offball_cut_kind > 0
            && pr.offball_cut_timer_ds > 0
            && akind != 2
            && akind != 5
        {
            let cs = if pr.offball_cut_side >= 0 { 1.0 } else { -1.0 };
            let ct = pr.offball_cut_timer_ds;
            match pr.offball_cut_kind {
                1 => {
                    // Pass & Cut: dive toward basket arc, then clear out cleanly to weak corner
                    let (cx, cy, spd) = if ct >= 10 {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 2.1, cs * 1.45);
                        (tx, ty, 0.86)
                    } else {
                        let (tx, ty) = bounds.clamp(
                            rim_xy.0 - attack_dir * 1.4,
                            -cs * (self.geom.corner_three_dist_m - 0.20),
                        );
                        (tx, ty, 0.64)
                    };
                    return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                }
                2 => {
                    // Backdoor: explosive dive behind overplaying defender, then peel out
                    let (cx, cy, spd) = if ct >= 6 {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 1.75, cs * 1.15);
                        (tx, ty, 0.90)
                    } else {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 1.6, -cs * 2.25);
                        (tx, ty, 0.68)
                    };
                    return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                }
                3 => {
                    // V-Cut / L-Cut: jab slow toward elbow then pop cleanly back to perimeter anchor
                    if ct >= 8 {
                        let (tx, ty) = bounds.clamp(px + attack_dir * 1.1, py * 0.65);
                        return OffenseKinematicTarget::new(
                            tx,
                            ty,
                            Some(PlayerActionState::Jog),
                            0.52,
                            None,
                        );
                    } else {
                        return OffenseKinematicTarget::new(
                            anchor_xy.0,
                            anchor_xy.1,
                            None,
                            0.78,
                            None,
                        );
                    }
                }
                4 | 5 => {
                    if let Some(screen) = offball_screens.first() {
                        let s_xy = screen.screener_xy;
                        let (_, rxy, rspd) = compute_offball_screen_read(
                            (px, py),
                            s_xy,
                            my_def_xy,
                            handler_xy,
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            &self.geom,
                        );
                        let (rxy, ry) =
                            Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                        return OffenseKinematicTarget::new(
                            rxy,
                            ry,
                            Some(PlayerActionState::Jog),
                            rspd,
                            None,
                        );
                    }
                }
                _ => {}
            }
        }

        // Handler synchronized setup (Staging) / shoulder-rub when an active on-ball screen targets this handler
        if is_handler && in_frontcourt {
            if let Some((b_scr_p, b_tgt_p)) = active_ball_screen {
                if b_tgt_p == p_pos && akind != 5 {
                    let s_xy = off_xy[b_scr_p];
                    let dist_scr = libm::hypot(s_xy.0 - px, s_xy.1 - py);
                    let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
                    let screen_ready = self.state.screen_ready_ticks[off_idx] >= 1;
                    let screen_contact = self.state.play_screen_contact_ds[off_idx] >= 1;
                    let can_stage = !screen_ready
                        && !screen_contact
                        && sc_ds > 70
                        && self.state.transition_window_ds[off_idx] == 0
                        && s_xy.0 * attack_dir > 0.5
                        && dist_scr < 7.0
                        && self.state.closely_guarded_timer_ds < 25;
                    if can_stage {
                        // Staging: hold calmly near the high tactical anchor so the screener
                        // can sprint to a stationary hip target instead of chasing a moving ball handler.
                        if dist_scr > 1.4 {
                            let (mut cx, cy) = bounds.clamp(anchor_xy.0, anchor_xy.1);
                            cx = if attack_dir > 0.0 {
                                cx.max(1.35)
                            } else {
                                cx.min(-1.35)
                            };
                            let dist_anchor = libm::hypot(cx - px, cy - py);
                            let spd = if px * attack_dir < 1.2 {
                                0.65 * tempo
                            } else if dist_anchor > 1.0 {
                                0.45 * tempo
                            } else {
                                0.15 * tempo
                            };
                            return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                        } else {
                            let (mut cx, cy) = bounds.clamp(px - attack_dir * 0.15, py);
                            cx = if attack_dir > 0.0 {
                                cx.max(1.35)
                            } else {
                                cx.min(-1.35)
                            };
                            let spd = if px * attack_dir < 1.2 {
                                0.65 * tempo
                            } else {
                                0.20 * tempo
                            };
                            return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                        }
                    } else if (screen_ready || screen_contact) && dist_scr < 5.5 {
                        let rub_sign = crate::tactics::choose_screen_rub_sign(
                            (px, py),
                            s_xy,
                            self.geom.half_width_m,
                        );
                        let scr_r = self.state.team_states[off_idx].active_lineup_slots[b_scr_p];
                        let scr_facing = if scr_r != ROSTER_IDX_NONE {
                            self.state.players[usize::from(scr_r)].facing_rad
                        } else {
                            0.0
                        };
                        let scr_geom = crate::tactics::compute_ball_screen_geometry(
                            (px, py),
                            s_xy,
                            scr_facing,
                            handler_def_xy,
                            rim_xy,
                            rub_sign,
                        );
                        let (raw_hx, raw_hy, spd) =
                            if (handler_def_xy.1 - py) * rub_sign > 0.35 && !screen_contact {
                                // Reject screen when on-ball defender overplays screen side
                                (px + attack_dir * 1.25, py - rub_sign * 1.15, 0.80)
                            } else {
                                // Tight shoulder-rub tangent matched to blocking normal
                                (scr_geom.shoulder_rub_xy.0, scr_geom.shoulder_rub_xy.1, 0.88)
                            };
                        let (mut cx, cy) = bounds.clamp(raw_hx, raw_hy);
                        cx = if attack_dir > 0.0 {
                            cx.max(1.35)
                        } else {
                            cx.min(-1.35)
                        };
                        return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                    }
                }
            }
        }

        let handoff_error = if is_handler && in_frontcourt {
            match self.plan_play_handoff(off_idx, phase, active_ball_screen.is_some()) {
                Ok(Some(plan)) if plan.mode != crate::model::PlayHandoffMode::Continue => {
                    return OffenseKinematicTarget::new(
                        plan.target.0,
                        plan.target.1,
                        None,
                        if plan.mode == crate::model::PlayHandoffMode::Release {
                            0.62
                        } else {
                            0.0
                        },
                        None,
                    );
                }
                Err(error) => Some(error),
                _ => None,
            }
        } else {
            None
        };
        let mut target = self.offense_kinematic_target_tail(OffenseTailContext {
            off_idx,
            p_pos,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            my_def_xy,
            handler_is_driving,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            offball_screens,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
            akind,
            act,
            anchor_xy,
            bounds,
            graph_screen_role_count,
            graph_screen_roles,
            is_ghost_screen,
            is_gortat_seal,
            is_zone_high_low,
            pr,
            px,
            py,
            role_idx,
            screen_angle_rad,
            target_pos,
            target_xy,
            tempo,
        });
        target.handoff_error = handoff_error;
        target
    }

    /// Continuation of [`Self::compute_offense_kinematic_target`] after the play-handoff
    /// check. Destructures `ctx` into the caller's local names so the body reads the
    /// same as before the split.
    fn offense_kinematic_target_tail(&self, ctx: OffenseTailContext<'_>) -> OffenseKinematicTarget {
        let OffenseTailContext {
            off_idx,
            p_pos,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            my_def_xy,
            handler_is_driving,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            offball_screens,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
            akind,
            act,
            anchor_xy,
            bounds,
            graph_screen_role_count,
            graph_screen_roles,
            is_ghost_screen,
            is_gortat_seal,
            is_zone_high_low,
            pr,
            px,
            py,
            role_idx,
            screen_angle_rad,
            target_pos,
            target_xy,
            tempo,
        } = ctx;

        match akind {
            // SetScreen: screen directly on target's defender outer hip (never averaged with static anchor)
            2 => {
                let sdef_xy = (0..5)
                    .filter(|&i| def_active[i])
                    .map(|i| def_xy[i])
                    .min_by(|a, b| {
                        let distance = |p: (f64, f64)| {
                            (p.0 - target_xy.0).powi(2) + (p.1 - target_xy.1).powi(2)
                        };
                        distance(*a).total_cmp(&distance(*b))
                    })
                    .unwrap_or((target_xy.0 + attack_dir * 0.85, target_xy.1 * 0.88));

                let dx_h = sdef_xy.0 - target_xy.0;
                let dy_h = sdef_xy.1 - target_xy.1;
                let dn = libm::hypot(dx_h, dy_h).max(0.25);
                let hip_side = if target_pos == handler_pos_idx
                    && self.geom.half_width_m - sdef_xy.1.abs() < 2.2
                {
                    if sdef_xy.1 >= 0.0 {
                        -1.0
                    } else {
                        1.0
                    }
                } else if target_xy.1 >= 0.0 {
                    1.0
                } else {
                    -1.0
                };
                let (mut sx, mut sy) = if let Some(angle) =
                    screen_angle_rad.filter(|angle| angle.abs() > 1.0e-9)
                {
                    (
                        sdef_xy.0 - (dx_h / dn) * 0.35 + 0.62 * libm::cos(angle),
                        sdef_xy.1 + 0.62 * libm::sin(angle),
                    )
                } else if target_pos == handler_pos_idx {
                    let g = crate::tactics::compute_ball_screen_geometry(
                        target_xy,
                        (px, py),
                        pr.facing_rad,
                        sdef_xy,
                        rim_xy,
                        hip_side,
                    );
                    g.anchor_xy
                } else {
                    (sdef_xy.0 - (dx_h / dn) * 0.18, sdef_xy.1 + hip_side * 0.58)
                };

                let is_second_stagger = (0..role_idx).any(|prev| {
                    graph_screen_roles[..graph_screen_role_count].iter().any(
                        |(screener_role, target_role)| {
                            *screener_role == prev && *target_role == usize::from(act.3)
                        },
                    )
                });
                if is_second_stagger {
                    let vx = anchor_xy.0 - sx;
                    let vy = anchor_xy.1 - sy;
                    let vn = libm::hypot(vx, vy).max(0.1);
                    sx += (vx / vn) * 1.25;
                    sy += (vy / vn) * 1.25;
                }
                // A Ghost Screen is set out of the defender's path: the screener
                // shows the screen from the hip but leaves the switch lane open,
                // so the defense may legally trail over the top.
                if is_ghost_screen {
                    let ghost_offset = 0.55;
                    sx += (dx_h / dn) * ghost_offset;
                    sy += (dy_h / dn) * ghost_offset;
                }
                // 持球掩护紧贴防守人外髋设障，同时与持球人保持 1.28 m 以上安全体距
                if target_pos == handler_pos_idx {
                    (sx, sy) = Self::push_outside_radius(sx, sy, handler_xy.0, handler_xy.1, 1.28);
                }
                let (mut cx, cy) = bounds.clamp(sx, sy);
                if in_frontcourt {
                    cx = if attack_dir > 0.0 {
                        cx.max(1.35)
                    } else {
                        cx.min(-1.35)
                    };
                }
                let dist_spot = libm::hypot(cx - px, cy - py);
                let already_planted = pr.action_state == PlayerActionState::SetScreen;
                let plant_radius =
                    if target_pos == handler_pos_idx && target_xy.0 * attack_dir > 0.5 {
                        if already_planted {
                            1.65
                        } else {
                            1.15
                        }
                    } else {
                        0.90
                    };
                if dist_spot < plant_radius {
                    // Request the plant now. The physics observation still rejects
                    // a moving or airborne setter; attempted moving contact remains foulable.
                    OffenseKinematicTarget::new(
                        cx,
                        cy,
                        Some(PlayerActionState::SetScreen),
                        0.0,
                        None,
                    )
                } else {
                    let (ov, app_spd) = if dist_spot > 1.6 {
                        (Some(PlayerActionState::Sprint), 0.95 * tempo)
                    } else {
                        (Some(PlayerActionState::Jog), 0.84 * tempo)
                    };
                    OffenseKinematicTarget::new(cx, cy, ov, app_spd, None)
                }
            }
            // DHO: handler waits calmly at hub while cutter wraps tightly around ball shoulder
            5 => {
                if is_handler {
                    OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.54 * tempo, None)
                } else {
                    // 递手伙伴与持球人保持 2.0 m 以上，以短传完成递手
                    let brush_y = handler_xy.1 + if handler_xy.1 >= 0.0 { 2.0 } else { -2.0 };
                    let (cx, cy) = bounds.clamp(handler_xy.0 - attack_dir * 0.25, brush_y);
                    let (bx, by) = Self::push_outside_radius(
                        cx * 0.75 + anchor_xy.0 * 0.25,
                        cy * 0.75 + anchor_xy.1 * 0.25,
                        handler_xy.0,
                        handler_xy.1,
                        2.0,
                    );
                    OffenseKinematicTarget::new(
                        bx,
                        by,
                        Some(PlayerActionState::Jog),
                        0.74 * tempo,
                        None,
                    )
                }
            }
            // RollToRim: coverage-aware Short-Roll vs Blitz/Show, Pick & Pop, or curved Roll
            3 => {
                // A Gortat Seal rolls only far enough to occupy the help
                // defender's lane, then stops short of the rim.
                if is_gortat_seal {
                    let seal_y = if handler_xy.1 >= 0.0 { -1.35 } else { 1.35 };
                    let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 2.85, seal_y);
                    let (rx, ry) =
                        Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                    return OffenseKinematicTarget::new(rx, ry, None, 0.80 * tempo, None);
                }
                // 顺下 / 短顺下 / 外弹 / 换防卡位：完全基于公开球场观测与自身公开射程
                let def_idx = 1 - off_idx;
                let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
                let mut pub_defs: [Option<crate::tactics::PublicPnrPlayer>; 5] = [None; 5];
                let mut nearest_def_h_cm = snap.physical.height_cm;
                let mut nearest_def_d = f64::INFINITY;
                for i in 0..5 {
                    let dr = self.state.team_states[def_idx].active_lineup_slots[i];
                    if dr != ROSTER_IDX_NONE && def_active[i] {
                        let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                        if let Some(dsnap) = self.teams[def_idx].players.get(d_rank) {
                            let dp = &self.state.players[usize::from(dr)];
                            pub_defs[i] =
                                Some(crate::tactics::PublicPnrPlayer::from_state(dr, dp, dsnap));
                            let d = libm::hypot(dp.x_m - px, dp.y_m - py);
                            if d < nearest_def_d {
                                nearest_def_d = d;
                                nearest_def_h_cm = dsnap.physical.height_cm;
                            }
                        }
                    }
                }
                let pub_cov = if handler_r != ROSTER_IDX_NONE {
                    let h_rank = (handler_r as usize).saturating_sub(off_idx * 15);
                    if let Some(hsnap) = self.teams[off_idx].players.get(h_rank) {
                        let hp = &self.state.players[usize::from(handler_r)];
                        let pub_h =
                            crate::tactics::PublicPnrPlayer::from_state(handler_r, hp, hsnap);
                        let pub_s = crate::tactics::PublicPnrPlayer::from_state(
                            self.state.team_states[off_idx].active_lineup_slots[p_pos],
                            pr,
                            snap,
                        );
                        let (cov, _, _) = crate::tactics::observe_pnr_coverage_public(
                            &pub_h, &pub_s, &pub_defs, rim_xy, attack_dir,
                        );
                        cov
                    } else {
                        crate::tactics::ObservedPnrCoverage::None
                    }
                } else {
                    crate::tactics::ObservedPnrCoverage::None
                };
                let eff_cov = if pub_cov.is_active() {
                    pub_cov
                } else {
                    match observed_pnr_cov {
                        Some(PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover) => {
                            crate::tactics::ObservedPnrCoverage::HedgeOrBlitz
                        }
                        Some(PnrCoverageKind::Switch) => {
                            crate::tactics::ObservedPnrCoverage::Switch
                        }
                        Some(PnrCoverageKind::Drop) => crate::tactics::ObservedPnrCoverage::Drop,
                        _ => crate::tactics::ObservedPnrCoverage::None,
                    }
                };
                let (_, (raw_rx, raw_ry), roll_spd) =
                    crate::tactics::compute_screener_release_target(
                        eff_cov,
                        (px, py),
                        handler_xy,
                        rim_xy,
                        attack_dir,
                        snap.attributes[AttrIdx::ThreePoint],
                        snap.tendencies.pnr_roll_vs_pop,
                        paint_occupied,
                        snap.physical.height_cm - nearest_def_h_cm,
                    );
                let (cx, cy) = bounds.clamp(raw_rx, raw_ry);
                let (rx, ry) =
                    Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                OffenseKinematicTarget::new(rx, ry, None, roll_spd * tempo, None)
            }
            // Off-ball Cut / Curl / Flare
            4 => {
                if let Some(screen) = offball_screens
                    .iter()
                    .find(|screen| screen.cutter_pos == p_pos)
                {
                    let s_xy = screen.screener_xy;
                    {
                        let (rk, rxy, rspd) = compute_offball_screen_read(
                            (px, py),
                            s_xy,
                            my_def_xy,
                            handler_xy,
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            &self.geom,
                        );
                        let cside = if py >= 0.0 { 1 } else { -1 };
                        let (rxy, ry) =
                            Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                        return OffenseKinematicTarget::new(
                            rxy,
                            ry,
                            Some(PlayerActionState::Jog),
                            rspd,
                            Some((rk, 11, cside)),
                        );
                    }
                }
                OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.82 * tempo, None)
            }
            // DribbleHold / LowPost PostBackdown
            1 => {
                if act.1 == 6 {
                    if is_handler {
                        let (bx, by) = bounds
                            .clamp(rim_xy.0 - attack_dir * 2.15, (py * 0.65).clamp(-2.8, 2.8));
                        OffenseKinematicTarget::new(
                            bx,
                            by,
                            Some(PlayerActionState::PostBackdown),
                            0.50 * tempo,
                            None,
                        )
                    } else {
                        let dist_post = libm::hypot(anchor_xy.0 - px, anchor_xy.1 - py);
                        let ov = if dist_post < 1.25 {
                            Some(PlayerActionState::PostBackdown)
                        } else {
                            None
                        };
                        OffenseKinematicTarget::new(
                            anchor_xy.0,
                            anchor_xy.1,
                            ov,
                            0.72 * tempo,
                            None,
                        )
                    }
                } else {
                    OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.54 * tempo, None)
                }
            }
            // SpaceAnchor + Drive & Reaction + Off-Ball Cuts + Continuous Spacing Potential Field
            _ => {
                if !is_handler {
                    if let Some(screen) = offball_screens
                        .iter()
                        .find(|screen| screen.cutter_pos == p_pos)
                    {
                        let s_xy = screen.screener_xy;
                        {
                            let (rk, rxy, rspd) = compute_offball_screen_read(
                                (px, py),
                                s_xy,
                                my_def_xy,
                                handler_xy,
                                attack_dir,
                                snap.attributes[AttrIdx::ThreePoint],
                                &self.geom,
                            );
                            let cside = if py >= 0.0 { 1 } else { -1 };
                            let (rxy, ry) =
                                Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                            return OffenseKinematicTarget::new(
                                rxy,
                                ry,
                                Some(PlayerActionState::Jog),
                                rspd,
                                Some((rk, 11, cside)),
                            );
                        }
                    }
                    if handler_is_driving {
                        let d_my_rim = self.geom.dist_to_rim(my_def_xy.0, my_def_xy.1, attack_dir);
                        let drive_target_xy = (
                            self.state.active_drive_target_xy[0],
                            self.state.active_drive_target_xy[1],
                        );
                        let (base_rx, base_ry, base_rspd) = compute_drive_and_react_relocation(
                            px,
                            py,
                            handler_xy,
                            drive_target_xy,
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            d_my_rim,
                            &self.geom,
                        );
                        let mut defenders_xy: [Option<(f64, f64)>; 5] = [None; 5];
                        let def_idx = 1 - off_idx;
                        for (di, &dr) in self.state.team_states[def_idx]
                            .active_lineup_slots
                            .iter()
                            .enumerate()
                        {
                            if dr != ROSTER_IDX_NONE {
                                let dp = &self.state.players[usize::from(dr)];
                                defenders_xy[di] = Some((dp.x_m, dp.y_m));
                            }
                        }
                        let (rx, ry, rspd) = crate::tactics::compute_offball_sightline_relocation(
                            (base_rx, base_ry),
                            base_rspd,
                            handler_xy,
                            drive_target_xy,
                            &defenders_xy,
                            attack_dir,
                            &self.geom,
                        );
                        return OffenseKinematicTarget::new(rx, ry, None, rspd, None);
                    }
                    if in_frontcourt && (px * attack_dir) > 3.0 && active_cutter_count == 0 {
                        let d_my = libm::hypot(my_def_xy.0 - px, my_def_xy.1 - py);
                        let d_ball_off = libm::hypot(handler_xy.0 - px, handler_xy.1 - py);
                        let d_ball_def =
                            libm::hypot(handler_xy.0 - my_def_xy.0, handler_xy.1 - my_def_xy.1);
                        let cside = if py >= 0.0 { 1 } else { -1 };
                        let obm = snap.attributes[AttrIdx::OffBallMovement];
                        let iq = snap.attributes[AttrIdx::ShotSelectionIq];
                        if !paint_occupied
                            && d_my
                                <= self
                                    .tunables
                                    .decision
                                    .backdoor_cut_overplay_dist_m
                                    .min(1.65)
                            && d_ball_def + 0.85 < d_ball_off
                            && (obm as u16 + iq as u16) >= 145
                        {
                            let bd_y = if py >= 0.0 { 1.35 } else { -1.35 };
                            let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 1.75, bd_y);
                            return OffenseKinematicTarget::new(
                                cx,
                                cy,
                                None,
                                0.88,
                                Some((2, 14, cside)),
                            );
                        }
                        if d_my < 1.25 && pr.feet_set_ticks >= 22 && obm >= 68 {
                            let (jx, jy) = bounds.clamp(px + attack_dir * 1.1, py * 0.65);
                            return OffenseKinematicTarget::new(
                                jx,
                                jy,
                                Some(PlayerActionState::Jog),
                                0.52,
                                Some((3, 13, cside)),
                            );
                        }
                    }
                    if in_frontcourt {
                        // A zone high-low action reads the public defense shape:
                        // if the help defender is up at the high slot, take the
                        // low lane under the zone; if the help is low, lift to
                        // the high slot. This is the only "scouting" the
                        // offense is allowed, and it uses court positions only.
                        if is_zone_high_low {
                            let def_team = 1 - off_idx;
                            let help_is_high =
                                def_active.iter().enumerate().any(|(pos, &active)| {
                                    if !active {
                                        return false;
                                    }
                                    let roster =
                                        self.state.team_states[def_team].active_lineup_slots[pos];
                                    roster != ROSTER_IDX_NONE
                                        && self.state.players[usize::from(roster)].y_m.abs() > 3.0
                                });
                            let (hx, hy) = if help_is_high {
                                // Low lane: dive under the high help.
                                (
                                    rim_xy.0 - attack_dir * 2.45,
                                    if py >= 0.0 { -2.05 } else { 2.05 },
                                )
                            } else {
                                // High slot: lift above the zone.
                                (
                                    rim_xy.0 - attack_dir * 7.2,
                                    if py >= 0.0 { 3.2 } else { -3.2 },
                                )
                            };
                            let (cx, cy) = bounds.clamp(hx, hy);
                            let (rx, ry) =
                                Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                            return OffenseKinematicTarget::new(rx, ry, None, 0.78 * tempo, None);
                        }
                        let spread = 1.0
                            + (f64::from(self.teams[off_idx].tactics.default_spacing) - 75.0)
                                * 0.004;
                        let spacing_anchor = (
                            handler_xy.0 + (anchor_xy.0 - handler_xy.0) * spread,
                            handler_xy.1 + (anchor_xy.1 - handler_xy.1) * spread,
                        );
                        let spaced = evaluate_spacing_potential_field(
                            p_pos,
                            snap,
                            spacing_anchor,
                            off_xy,
                            off_active,
                            def_xy,
                            def_active,
                            handler_xy,
                            handler_is_driving,
                            attack_dir,
                            &self.geom,
                            &self.tunables,
                        );
                        let d_sp = libm::hypot(spaced.0 - px, spaced.1 - py);
                        let (target_x, target_y, sp_spd) = if d_sp > 2.2 {
                            (spaced.0, spaced.1, 0.66 * tempo)
                        } else if d_sp > 0.55 {
                            (spaced.0, spaced.1, 0.50 * tempo)
                        } else {
                            // Anti-statue perimeter relocation: corner lift/drift or tangential arc shake
                            let phase = (self.state.sim_tick as f64) * 0.16
                                + (p_pos as f64) * std::f64::consts::FRAC_PI_2;
                            let wave = libm::sin(phase);
                            let in_corner = (rim_xy.0 - px) * attack_dir < 3.8 && py.abs() > 4.8;
                            let (dx, dy) = if in_corner {
                                // Corner lift/drift along sideline away from baseline (never clamped on baseline)
                                let lift = 0.15 + 0.65 * 0.5 * (1.0 + wave);
                                (-attack_dir * lift, -py.signum() * 0.22 * (1.0 - wave.abs()))
                            } else {
                                let rx = px - rim_xy.0;
                                let ry = py - rim_xy.1;
                                let rn = libm::hypot(rx, ry).max(1.0);
                                (-ry / rn * 0.80 * wave, rx / rn * 0.80 * wave)
                            };
                            let (cx, cy) = bounds.clamp(spaced.0 + dx, spaced.1 + dy);
                            let (px_out, py_out) =
                                Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.1);
                            let (rx, ry) = bounds.clamp(px_out, py_out);
                            (rx, ry, (0.36 * tempo).clamp(0.28, 0.46))
                        };
                        return OffenseKinematicTarget::new(target_x, target_y, None, sp_spd, None);
                    }
                }
                OffenseKinematicTarget::new(
                    anchor_xy.0,
                    anchor_xy.1,
                    None,
                    (0.62 * tempo).clamp(0.46, 0.72),
                    None,
                )
            }
        }
    }
}

#[cfg(test)]
mod navigation_spacing_tests {
    use super::*;
    use crate::engine::physics::LocomotionProfile;
    use crate::physics::CourtGeometry;
    use crate::tunables::PhysicsTunables;

    #[test]
    fn spacing_makes_the_interior_teammate_yield_at_either_sideline() {
        let court = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = court.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let profile = LocomotionProfile::from_tunables(&PhysicsTunables::default());
        for side in [-1.0, 1.0] {
            let near_boundary = PlayerRuntimeState {
                y_m: side * bounds.max_y,
                ..PlayerRuntimeState::default()
            };
            let edge_nav = NavigationVelocity::for_player(&near_boundary, bounds, 8.0, &profile);
            let (interior, edge) = spacing_pair_response(
                (NavigationVelocity::UNRESTRICTED, edge_nav),
                ((0.0, 0.0), (0.0, 0.0)),
                (0.0, side),
                3.0,
                (0.5, 0.5),
            );
            assert_eq!(edge, (0.0, 0.0));
            assert_eq!(interior, (0.0, -3.0 * side));
            // An interior receiver/screener is committed and does not get moved.
            let held = spacing_pair_response(
                (NavigationVelocity::UNRESTRICTED, edge_nav),
                ((0.0, 0.0), (0.0, 0.0)),
                (0.0, side),
                3.0,
                (0.0, 1.0),
            );
            assert_eq!(held, ((0.0, 0.0), (0.0, 0.0)));
        }
    }

    #[test]
    fn a_runner_who_cannot_yield_brakes_instead_of_holding_speed_into_a_teammate() {
        let court = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = court.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let profile = LocomotionProfile::from_tunables(&PhysicsTunables::default());
        // Sprinting down the left sideline at 8 m/s with the handler 0.7 m away toward
        // the middle of the court: no room to yield outward and the handler never moves.
        let runner = PlayerRuntimeState {
            y_m: -bounds.max_y,
            vx_m_s: -8.0,
            ..PlayerRuntimeState::default()
        };
        let nav = NavigationVelocity::for_player(&runner, bounds, 8.0, &profile);
        let (edge, handler) = spacing_pair_response(
            (nav, NavigationVelocity::UNRESTRICTED),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (1.0, 0.0),
        );
        let braked = (-8.0 + edge.0, edge.1);
        assert_eq!(handler, (0.0, 0.0));
        assert_eq!(edge, (1.0, 0.0), "brake along the motion, never outward");
        assert!(
            libm::hypot(braked.0, braked.1) < 7.5,
            "speed drops: {braked:?}"
        );
        // A teammate with room absorbs the whole correction: nobody brakes.
        let absorbed = spacing_pair_response(
            (nav, NavigationVelocity::UNRESTRICTED),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.5, 0.5),
        );
        assert_eq!(absorbed, ((0.0, 0.0), (0.0, 5.0)));
        // In the open court nothing is clipped, so the shares are symmetric.
        let open = spacing_pair_response(
            (
                NavigationVelocity::UNRESTRICTED,
                NavigationVelocity::UNRESTRICTED,
            ),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.5, 0.5),
        );
        assert_eq!(open, ((0.0, -2.5), (0.0, 2.5)));
        // A handler (weight 0) never brakes for a teammate; the teammate yields.
        let handler_pair = spacing_pair_response(
            (
                NavigationVelocity::UNRESTRICTED,
                NavigationVelocity::UNRESTRICTED,
            ),
            ((5.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.0, 1.0),
        );
        assert_eq!(handler_pair, ((0.0, 0.0), (0.0, 5.0)));
    }
}
