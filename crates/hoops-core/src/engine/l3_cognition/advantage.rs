//! L3 局部可观测优势状态 $V(s)$（Local Observable Advantage State）。
//!
//! 严格遵守公开信息边界与 0-alloc 确定性原则：
//! - 仅从当前球员自身的 `WorldBelief`、`CourtGeometry`、`rim_xy` 与公开进攻时钟 `shot_clock_ds` 计算；
//! - 绝不读取任何其他球员的私有 `ActiveIntent` 或对手防守战术；
//! - 全程纯栈标量与 `libm` 数学，Home/Away 100% 几何对称，动态适配 NBA/FIBA 场地尺寸。

use crate::engine::l3_cognition::harness::WorldBelief;
use crate::enums::PlayerActionState;
use crate::physics::CourtGeometry;

/// 基于个体 `WorldBelief` 与公开进攻时钟派生的篮球局势态（0-alloc、`Copy`、零硬编码回合状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum CourtSituation {
    /// 转换进攻/防守未落位（`def_set_index < 0.45`）
    Transition = 0,
    /// 阵地中性对峙（防守已落位、暂无明显突破或协防轮转缺口，时钟充裕）
    #[default]
    NeutralSet = 1,
    /// 动态优势已撬动（持球突破优势或协防轮转缺口已打开，应果断惩罚而非无故重置）
    AdvantageLive = 2,
    /// 读秒末段急迫态（`shot_clock_ds <= 55`，<= 5.5s）
    LateClock = 3,
}

/// 球员自身视野信念下提取的局部可观测优势状态 $V(s)$。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdvantageState {
    /// 防守护框完整度 `[0.0, 1.0]`：有防守人驻守篮下 ~3.2m 内时高，护框人被拉出或失位时低。
    pub rim_protection_index: f32,
    /// 持球人对主防人的物理突破优势 `[0.0, 1.0]`：主防人被甩在身后、绕掩护受阻或空间/角度失衡时高。
    pub on_ball_advantage: f32,
    /// 协防收缩制造的最大弱侧/空切/外线空位缺口 `[0.0, 1.0]`。
    pub help_rotation_gap: f32,
    /// 进攻时钟紧迫度 `[0.0, 1.0]`：24s→14s 平缓低位 (`0.05..0.15`)，14s→4s 单调上升，<=4s 饱和近 `1.0`。
    pub clock_urgency: f32,
    /// 防守落位完整度 `[0.0, 1.0]`：>=4 名防守人落位前场时高，转换快攻/以多打少时低。
    pub def_set_index: f32,
    /// 当前篮球局势态（由可观测物理优势与公开进攻时钟纯函数派生）。
    pub situation: CourtSituation,
}

impl AdvantageState {
    /// 基于个体 `WorldBelief`、`CourtGeometry` 与公开时钟计算 `AdvantageState`（0-alloc、确定性）。
    #[inline]
    pub fn compute(
        belief: &WorldBelief,
        geom: &CourtGeometry,
        off_idx: usize,
        def_idx: usize,
        rim_xy: (f64, f64),
        shot_clock_ds: u16,
    ) -> Self {
        let attack_dir = if rim_xy.0 >= 0.0 { 1.0_f64 } else { -1.0_f64 };
        let clock_urgency = compute_clock_urgency(shot_clock_ds);

        let handler_slot_opt = {
            let s = usize::from(belief.ball.owner_slot);
            if s < 10 && s / 5 == off_idx && belief.actors[s].active {
                Some(s)
            } else {
                None
            }
        };

        // 1. rim_protection_index & def_set_index（单次遍历 5 名可见/信念防守人）
        let mut rim_prot_sum = 0.0_f32;
        let mut set_count_f = 0.0_f32;
        let mut active_def_count = 0u8;
        let mut rim_helpers = 0u8;
        let mut close_to_handler_defs = 0u8;

        let fc_depth_scale = (geom.half_length_m * 0.25).max(2.0);

        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            active_def_count += 1;
            let dx_rim = ds.pos_xy[0] - rim_xy.0;
            let dy_rim = ds.pos_xy[1] - rim_xy.1;
            let d_rim = libm::hypot(dx_rim, dy_rim);

            // 护框完整度：3.6m 内平滑递增至 1.2m 饱和；正在绕掩护或高速远离篮筐时衰减
            if d_rim < 3.6 {
                let prox = ((3.6 - d_rim) / 2.4).clamp(0.0, 1.0) as f32;
                let vel_away = if d_rim > 0.15 {
                    (ds.vel_xy[0] * dx_rim + ds.vel_xy[1] * dy_rim) / d_rim
                } else {
                    0.0
                };
                let cue_mult = if ds.action_cue == PlayerActionState::NavScreen as u8 {
                    0.45_f32
                } else if vel_away > 1.5 {
                    0.72_f32
                } else {
                    1.0_f32
                };
                rim_prot_sum += prox * cue_mult;
            }
            if d_rim < 3.4 {
                rim_helpers += 1;
            }

            // 防守前场落位连续计数（转换快攻时自然偏低）
            let fc_depth = ds.pos_xy[0] * attack_dir;
            if fc_depth > 0.0 {
                set_count_f += (fc_depth / fc_depth_scale).clamp(0.0, 1.0) as f32;
            }

            if let Some(h_slot) = handler_slot_opt {
                let h_xy = belief.actors[h_slot].pos_xy;
                let d_h = libm::hypot(ds.pos_xy[0] - h_xy[0], ds.pos_xy[1] - h_xy[1]);
                if d_h < 2.35 {
                    close_to_handler_defs += 1;
                }
            }
        }

        let rim_protection_index = rim_prot_sum.clamp(0.0, 1.0);
        let scaled_set_count = if active_def_count > 0 && active_def_count < 5 {
            set_count_f * (5.0_f32 / active_def_count as f32)
        } else {
            set_count_f
        };
        let def_set_index = if scaled_set_count <= 1.5 {
            0.0_f32
        } else {
            ((scaled_set_count - 1.5) / 2.7).clamp(0.0, 1.0)
        };

        // 2. on_ball_advantage：基于持球人相对主防人的距离、角度、掩护绕防与扑防失衡
        let on_ball_advantage = if let Some(h_slot) = handler_slot_opt {
            let h_xy = belief.actors[h_slot].pos_xy;
            let to_rim_x = rim_xy.0 - h_xy[0];
            let to_rim_y = rim_xy.1 - h_xy[1];
            let dist_rim = libm::hypot(to_rim_x, to_rim_y).max(0.15);
            let ux = to_rim_x / dist_rim;
            let uy = to_rim_y / dist_rim;

            let mut nearest_d = f64::INFINITY;
            let mut nearest_slot = 0xFFusize;
            let mut nearest_xy = [rim_xy.0, rim_xy.1];
            let mut nearest_vel = [0.0_f64, 0.0_f64];
            let mut nearest_cue = 0u8;

            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let d = libm::hypot(ds.pos_xy[0] - h_xy[0], ds.pos_xy[1] - h_xy[1]);
                if d < nearest_d {
                    nearest_d = d;
                    nearest_slot = d_slot;
                    nearest_xy = ds.pos_xy;
                    nearest_vel = ds.vel_xy;
                    nearest_cue = ds.action_cue;
                }
            }

            if !nearest_d.is_finite() {
                1.0_f32
            } else {
                let rel_dx = nearest_xy[0] - h_xy[0];
                let rel_dy = nearest_xy[1] - h_xy[1];
                let along = rel_dx * ux + rel_dy * uy;
                let lateral = libm::fabs(rel_dx * uy - rel_dy * ux);
                let def_nav_screen = nearest_cue == PlayerActionState::NavScreen as u8;
                let def_closing_v = if nearest_d > 0.15 {
                    ((nearest_vel[0] * (-rel_dx) + nearest_vel[1] * (-rel_dy)) / nearest_d).max(0.0)
                } else {
                    0.0
                };

                // 检查主防人之外是否有第二名防守人直接封堵突破走廊
                let mut extra_blockers = 0u8;
                for d_pos in 0..5 {
                    let d_slot = def_idx * 5 + d_pos;
                    if d_slot == nearest_slot || !belief.actors[d_slot].active {
                        continue;
                    }
                    let ds = &belief.actors[d_slot];
                    let vx = ds.pos_xy[0] - h_xy[0];
                    let vy = ds.pos_xy[1] - h_xy[1];
                    let proj = vx * ux + vy * uy;
                    let perp = libm::fabs(vx * uy - vy * ux);
                    if proj > 0.30 && proj < dist_rim.min(4.6) && perp < 1.15 {
                        extra_blockers += 1;
                    }
                }

                let raw_adv = if def_nav_screen {
                    0.78_f32
                } else if along < 0.15 {
                    // 主防人已被过掉并落在身后
                    0.85_f32
                } else {
                    let sep_term = ((nearest_d - 1.35) / 1.45).clamp(0.0, 1.0) as f32;
                    let angle_term = ((lateral - 0.55) / 1.15).clamp(0.0, 0.70) as f32;
                    let closeout_term = if nearest_d < 3.6
                        && (def_closing_v > 1.5 || nearest_cue == PlayerActionState::Closeout as u8)
                    {
                        (((def_closing_v - 1.1) / 3.2).clamp(0.0, 0.55) as f32)
                            + if nearest_cue == PlayerActionState::Closeout as u8 {
                                0.15
                            } else {
                                0.0
                            }
                    } else {
                        0.0
                    };
                    (sep_term * 0.65 + angle_term * 0.55 + closeout_term).clamp(0.0, 1.0)
                };

                let blocker_damp = if extra_blockers >= 1 {
                    0.72_f32
                } else {
                    1.0_f32
                };
                (raw_adv * blocker_damp).clamp(0.0, 1.0)
            }
        } else {
            0.0_f32
        };

        // 3. help_rotation_gap：协防收缩或夹击时前场空位队友的最大旋转缺口
        let help_collapse = close_to_handler_defs >= 2 || rim_helpers >= 1;
        let max_threat_range = (geom.three_arc_radius_m + 1.85).max(9.0);
        let mut max_gap = 0.0_f32;

        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if Some(t_slot) == handler_slot_opt || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            if ts.pos_xy[0] * attack_dir <= 0.0 {
                continue;
            }
            let t_dist_rim = libm::hypot(rim_xy.0 - ts.pos_xy[0], rim_xy.1 - ts.pos_xy[1]);
            if t_dist_rim > max_threat_range {
                continue;
            }
            let mut min_def_d = f64::INFINITY;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let d = libm::hypot(ds.pos_xy[0] - ts.pos_xy[0], ds.pos_xy[1] - ts.pos_xy[1]);
                if d < min_def_d {
                    min_def_d = d;
                }
            }
            if min_def_d > 1.85 {
                let open_score = ((min_def_d - 1.85) / 1.75).clamp(0.0, 1.0) as f32;
                let gap = if help_collapse {
                    let collapse_lift = if min_def_d > 2.60 { 0.16_f32 } else { 0.0 };
                    (open_score + collapse_lift).clamp(0.0, 1.0)
                } else {
                    (open_score * 0.68).clamp(0.0, 1.0)
                };
                if gap > max_gap {
                    max_gap = gap;
                }
            }
        }

        let help_rotation_gap = max_gap.clamp(0.0, 1.0);
        let situation = if shot_clock_ds <= 55 {
            CourtSituation::LateClock
        } else if def_set_index < 0.45 {
            CourtSituation::Transition
        } else if on_ball_advantage >= 0.48 || help_rotation_gap >= 0.48 {
            CourtSituation::AdvantageLive
        } else {
            CourtSituation::NeutralSet
        };

        Self {
            rim_protection_index,
            on_ball_advantage,
            help_rotation_gap,
            clock_urgency,
            def_set_index,
            situation,
        }
    }
}

/// 平滑单调的进攻时钟紧迫度曲线：
/// - `shot_clock_ds >= 140` (>= 14s)：低位 `0.05..0.15`（鼓励耐心创造优势）
/// - `140 -> 40` ds (14s -> 4s)：平滑单调爬升
/// - `<= 40` ds (<= 4s)：饱和至 `1.0`
#[inline]
pub fn compute_clock_urgency(shot_clock_ds: u16) -> f32 {
    let sc = f32::from(shot_clock_ds);
    if sc >= 140.0 {
        let t = ((240.0 - sc.min(240.0)) / 100.0).clamp(0.0, 1.0);
        0.05 + 0.10 * t
    } else if sc > 40.0 {
        let t = ((140.0 - sc) / 100.0).clamp(0.0, 1.0);
        0.15 + 0.85 * (0.55 * t + 0.45 * t * t)
    } else {
        1.0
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
            action_cue: PlayerActionState::Idle as u8,
            signal_cue: 0,
            signal_target_slot: 0xFF,
        }
    }

    #[test]
    fn test_advantage_set_defense_vs_transition() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_slot(5.0, 0.0);
        belief.actors[0].has_ball = true;

        // 4+ defenders set in frontcourt
        let set_defs = [
            (6.5, 0.0),
            (11.2, 0.2),
            (8.0, 4.0),
            (8.5, -4.0),
            (10.5, 2.5),
        ];
        for (i, &(x, y)) in set_defs.iter().enumerate() {
            belief.actors[5 + i] = make_slot(x, y);
        }
        let adv_set = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 200);
        assert!(
            adv_set.def_set_index >= 0.85,
            "5 set frontcourt defenders should yield high def_set_index, got {:.3}",
            adv_set.def_set_index
        );

        // Transition: only 1 defender back in frontcourt, 4 trailing in backcourt
        let trans_defs = [
            (9.0, 0.0),
            (-4.0, 1.0),
            (-5.0, -2.0),
            (-6.0, 3.0),
            (-7.0, -1.0),
        ];
        for (i, &(x, y)) in trans_defs.iter().enumerate() {
            belief.actors[5 + i] = make_slot(x, y);
        }
        let adv_trans = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 200);
        assert!(
            adv_trans.def_set_index <= 0.15,
            "transition with 1 defender back must yield low def_set_index, got {:.3}",
            adv_trans.def_set_index
        );
    }

    #[test]
    fn test_advantage_rim_protection_present_vs_pulled_out() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_slot(5.5, 0.0);
        belief.actors[0].has_ball = true;

        // Defender anchored 1.5m from rim
        belief.actors[5] = make_slot(6.8, 0.0);
        belief.actors[9] = make_slot(rim_xy.0 - 1.5, 0.2);
        let adv_anchored = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 180);
        assert!(
            adv_anchored.rim_protection_index >= 0.70,
            "anchored rim protector should yield high rim_protection_index, got {:.3}",
            adv_anchored.rim_protection_index
        );

        // Rim protector pulled out to 3pt arc (6.5m from rim)
        belief.actors[9] = make_slot(rim_xy.0 - 6.5, 3.5);
        let adv_pulled = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 180);
        assert!(
            adv_pulled.rim_protection_index <= 0.05,
            "pulled-out rim protector should yield near-zero rim_protection_index, got {:.3}",
            adv_pulled.rim_protection_index
        );
    }

    #[test]
    fn test_advantage_help_rotation_gap_with_weak_side_shooter() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_slot(rim_xy.0 - 4.2, 2.0);
        belief.actors[0].has_ball = true;
        // Weak-side shooter wide open in opposite corner
        belief.actors[1] = make_slot(rim_xy.0 - 1.8, -6.5);

        // All defenders collapsed near ball/paint
        belief.actors[5] = make_slot(rim_xy.0 - 3.2, 1.5);
        belief.actors[6] = make_slot(rim_xy.0 - 2.0, 0.5);
        belief.actors[7] = make_slot(rim_xy.0 - 1.5, -0.8);
        let adv_open = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 160);
        assert!(
            adv_open.help_rotation_gap >= 0.85,
            "wide-open weak-side shooter during paint collapse must yield high help_rotation_gap, got {:.3}",
            adv_open.help_rotation_gap
        );

        // Defender closes out tightly onto weak-side shooter (1.1m)
        belief.actors[7] = make_slot(rim_xy.0 - 1.8, -5.4);
        let adv_covered = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 160);
        assert!(
            adv_covered.help_rotation_gap <= 0.05,
            "tightly covered teammate should yield near-zero help_rotation_gap, got {:.3}",
            adv_covered.help_rotation_gap
        );
    }

    #[test]
    fn test_advantage_clock_urgency_monotonic_curve() {
        let u240 = compute_clock_urgency(240);
        let u180 = compute_clock_urgency(180);
        let u140 = compute_clock_urgency(140);
        let u100 = compute_clock_urgency(100);
        let u70 = compute_clock_urgency(70);
        let u40 = compute_clock_urgency(40);
        let u10 = compute_clock_urgency(10);

        assert!((0.05..=0.15).contains(&u240), "24s urgency={u240}");
        assert!((0.05..=0.15).contains(&u140), "14s urgency={u140}");
        assert!(u240 <= u180 && u180 <= u140);
        assert!(u140 < u100 && u100 < u70 && u70 < u40);
        assert!(
            (u40 - 1.0).abs() < 1e-6,
            "4s urgency must saturate at 1.0, got {u40}"
        );
        assert!(
            (u10 - 1.0).abs() < 1e-6,
            "1s urgency must saturate at 1.0, got {u10}"
        );
    }

    #[test]
    fn test_advantage_home_away_exact_symmetry() {
        let geom = nba_geom();
        let home_rim = geom.rim_xy(1.0);
        let away_rim = geom.rim_xy(-1.0);

        let off_pts = [
            (5.5, 1.2),
            (11.0, -5.8),
            (6.5, 4.6),
            (8.2, -2.5),
            (9.5, 1.5),
        ];
        let def_pts = [
            (6.8, 1.0),
            (11.2, -1.2),
            (7.5, 3.8),
            (9.2, -2.1),
            (11.5, 0.3),
        ];

        let mut b_home = WorldBelief::default();
        b_home.ball.owner_slot = 0;
        for i in 0..5 {
            b_home.actors[i] = make_slot(off_pts[i].0, off_pts[i].1);
            b_home.actors[5 + i] = make_slot(def_pts[i].0, def_pts[i].1);
        }
        b_home.actors[0].has_ball = true;

        let mut b_away = WorldBelief::default();
        b_away.ball.owner_slot = 5;
        for i in 0..5 {
            b_away.actors[5 + i] = make_slot(-off_pts[i].0, -off_pts[i].1);
            b_away.actors[i] = make_slot(-def_pts[i].0, -def_pts[i].1);
        }
        b_away.actors[5].has_ball = true;

        let adv_home = AdvantageState::compute(&b_home, &geom, 0, 1, home_rim, 155);
        let adv_away = AdvantageState::compute(&b_away, &geom, 1, 0, away_rim, 155);

        assert!((adv_home.rim_protection_index - adv_away.rim_protection_index).abs() < 1e-5);
        assert!((adv_home.on_ball_advantage - adv_away.on_ball_advantage).abs() < 1e-5);
        assert!((adv_home.help_rotation_gap - adv_away.help_rotation_gap).abs() < 1e-5);
        assert!((adv_home.clock_urgency - adv_away.clock_urgency).abs() < 1e-5);
        assert!((adv_home.def_set_index - adv_away.def_set_index).abs() < 1e-5);
        assert_eq!(adv_home.situation, adv_away.situation);
    }

    #[test]
    fn m58_court_situation_derives_from_belief_and_clock() {
        let geom = nba_geom();
        let rim_xy = geom.rim_xy(1.0);
        let mut belief = WorldBelief::default();
        belief.ball.owner_slot = 0;
        belief.actors[0] = make_slot(5.0, 0.0);
        belief.actors[0].has_ball = true;
        // 4 defenders in backcourt -> Transition
        for i in 0..5 {
            belief.actors[5 + i] = make_slot(-4.0, (i as f64 - 2.0) * 1.5);
        }
        let adv_trans = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 180);
        assert_eq!(adv_trans.situation, CourtSituation::Transition);

        // Same positions with <= 5.5s -> LateClock takes precedence
        let adv_late = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 45);
        assert_eq!(adv_late.situation, CourtSituation::LateClock);

        // Set defense tightly guarding handler & teammates -> NeutralSet
        let set_offs = [
            (5.0, 0.0),
            (11.0, -5.5),
            (7.5, 4.5),
            (8.0, -3.5),
            (10.0, 2.0),
        ];
        let set_defs = [
            (6.1, 0.0),
            (11.1, -4.5),
            (8.2, 4.0),
            (8.8, -3.0),
            (10.6, 1.5),
        ];
        for i in 0..5 {
            belief.actors[i] = make_slot(set_offs[i].0, set_offs[i].1);
            belief.actors[5 + i] = make_slot(set_defs[i].0, set_defs[i].1);
        }
        belief.actors[0].has_ball = true;
        let adv_neutral = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 160);
        assert_eq!(adv_neutral.situation, CourtSituation::NeutralSet);

        // Primary defender beaten behind handler -> AdvantageLive
        belief.actors[5] = make_slot(3.5, 0.2);
        let adv_live = AdvantageState::compute(&belief, &geom, 0, 1, rim_xy, 160);
        assert_eq!(adv_live.situation, CourtSituation::AdvantageLive);
    }
}
