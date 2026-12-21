//! L3 无球进攻可供性生成（MeetPass / CrashBoard / TransitionBack / Cut / SetScreen / PopOut / Relocate / HoldSpace）。

use super::shared::{
    in_drive_corridor, is_in_corner_trap, is_shooting_action_cue, screener_quality, SpacingEval,
};
use super::{Affordance, AffordanceSet};
use crate::engine::l1_physics::feasibility;
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::floor_spacing::{
    assign_floor_slot_for_off_ball, OFF_BALL_SEPARATE_NEED_M,
};
use crate::engine::l3_cognition::harness::{abort_flags, IntentKind, PublicCue};
use crate::engine::l3_cognition::perception::wrap_angle;
use crate::engine::l4_coach::coach_intent::{OffensiveRole, PlayConcept};
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use crate::physics::PlayableBounds;
use hoops_spec::AttrIdx;

impl SimulationEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn extract_off_ball_affordances(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        out: &mut AffordanceSet,
    ) {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[off_idx];
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_xy = belief.actors[slot].pos_xy;
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);

        let three_attr = f32::from(snap.attributes[AttrIdx::ThreePoint]) / 99.0;
        let fin_attr = f32::from(snap.attributes[AttrIdx::Layup]) / 99.0;
        let reb_attr = f32::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0;
        let hustle_attr = f32::from(snap.attributes[AttrIdx::Hustle]) / 99.0;
        let vert_attr = f32::from(snap.attributes[AttrIdx::Vertical]) / 99.0;
        let str_attr = f32::from(snap.attributes[AttrIdx::Strength]) / 99.0;
        let speed_attr = f32::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0;
        let height_cm = snap.physical.height_cm as f32;
        let sc_ds = self.state.shot_clock_ds.unwrap_or(240);
        let adv = AdvantageState::compute(belief, &self.geom, off_idx, def_idx, rim_xy, sc_ds);
        let set_halfcourt = adv.def_set_index * (1.0 - adv.clock_urgency);
        let no_adv_against_wall = set_halfcourt
            * (1.0 - adv.on_ball_advantage)
            * (0.45 + 0.55 * adv.rim_protection_index);

        // 传球飞行中：纯基于 BallBelief 物理射线外推判断己方是否处于来球目标区域，主动迎球（MeetPass）
        if self.try_push_off_ball_meet_pass(slot, off_idx, nav_bounds, out) {
            return;
        }

        // 投篮前摇（GroundPrep/AirRise 公开投篮动作）或球已在投篮飞行中：即刻在 CrashBoard 与 TransitionBack 间博弈
        if self.try_push_off_ball_rebound_or_transition(
            slot,
            off_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            reb_attr,
            hustle_attr,
            vert_attr,
            height_cm,
            snap,
            out,
        ) {
            return;
        }

        // 寻找持球人与自身最近防守人（全部从 WorldBelief 读取）
        let handler_slot = belief.ball.owner_slot as usize;
        let has_handler =
            handler_slot < 10 && handler_slot / 5 == off_idx && belief.actors[handler_slot].active;
        let handler_xy = if has_handler {
            belief.actors[handler_slot].pos_xy
        } else {
            belief.ball.pos_xy
        };
        let handler_is_driving = has_handler
            && (belief.actors[handler_slot].action_cue == PlayerActionState::Drive as u8
                || belief.actors[handler_slot].signal_cue == PublicCue::AttackRim as u8);

        let mut my_def_d = 99.0_f64;
        let mut my_def_slot = 0xFF_u8;
        let mut my_def_xy = [rim_xy.0, rim_xy.1];
        let mut my_def_facing = 0.0_f64;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
            if d < my_def_d {
                my_def_d = d;
                my_def_slot = d_slot as u8;
                my_def_xy = ds.pos_xy;
                my_def_facing = ds.facing_rad;
            }
        }

        // 检查与最近队友间距（是否拥挤）
        let mut nearest_mate_d = 99.0_f64;
        let mut nearest_mate_xy = [0.0, 0.0];
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let d = libm::hypot(
                belief.actors[t_slot].pos_xy[0] - my_xy[0],
                belief.actors[t_slot].pos_xy[1] - my_xy[1],
            );
            if d < nearest_mate_d {
                nearest_mate_d = d;
                nearest_mate_xy = belief.actors[t_slot].pos_xy;
            }
        }

        // M9-D DeadDribble 接应解围（Bailout Flash）：持球人合球遇压时，仅最近一名无球队友向 3.8m 安全接应点切出（避免多人扎堆）
        if has_handler && belief.actors[handler_slot].dribble_gathered {
            let d_to_h = libm::hypot(my_xy[0] - handler_xy[0], my_xy[1] - handler_xy[1]);
            if d_to_h > 3.2 && d_to_h < 8.5 {
                let mut is_closest_outlet = true;
                for o_pos in 0..5 {
                    let o_slot = off_idx * 5 + o_pos;
                    if o_slot == slot || o_slot == handler_slot || !belief.actors[o_slot].active {
                        continue;
                    }
                    let od = libm::hypot(
                        belief.actors[o_slot].pos_xy[0] - handler_xy[0],
                        belief.actors[o_slot].pos_xy[1] - handler_xy[1],
                    );
                    if od + 1e-6 < d_to_h
                        || ((od - d_to_h).abs() <= 1e-6 && (o_slot % 5) < (slot % 5))
                    {
                        is_closest_outlet = false;
                        break;
                    }
                }
                if is_closest_outlet {
                    let dir_x = (my_xy[0] - handler_xy[0]) / d_to_h;
                    let dir_y = (my_xy[1] - handler_xy[1]) / d_to_h;
                    let (bx, by) =
                        nav_bounds.clamp(handler_xy[0] + dir_x * 3.8, handler_xy[1] + dir_y * 3.8);
                    out.push(Affordance {
                        kind: IntentKind::Cut,
                        target_slot: handler_slot as u8,
                        target_xy: [bx, by],
                        expected_value: 1.14 - (d_to_h as f32 - 3.2) * 0.04,
                        spacing_value: 0.16,
                        coach_alignment: 0.10,
                        risk_cost: 0.05,
                        commit_ticks: 3,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                }
            }
        }

        // 1. Cut（空切机会）
        let paint_crowd = (0..5)
            .filter(|&p| {
                let s = off_idx * 5 + p;
                if s == slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                let to_rim_tx = rim_xy.0 - ts.pos_xy[0];
                let to_rim_ty = rim_xy.1 - ts.pos_xy[1];
                let d_now = libm::hypot(to_rim_tx, to_rim_ty);
                let d_fut = libm::hypot(
                    ts.pos_xy[0] + ts.vel_xy[0] * 0.5 - rim_xy.0,
                    ts.pos_xy[1] + ts.vel_xy[1] * 0.5 - rim_xy.1,
                );
                let vel_toward_rim = if d_now > 0.2 {
                    (ts.vel_xy[0] * to_rim_tx + ts.vel_xy[1] * to_rim_ty) / d_now
                } else {
                    0.0
                };
                d_now < 3.6 || d_fut < 3.0 || (d_now < 6.2 && vel_toward_rim > 1.8)
            })
            .count();

        let ang_def_to_me = libm::atan2(my_xy[1] - my_def_xy[1], my_xy[0] - my_def_xy[0]);
        let def_look_away = libm::fabs(wrap_angle(my_def_facing - ang_def_to_me));
        let was_cutting = harness.intent.kind == IntentKind::Cut;
        let def_turned_head = def_look_away > (if was_cutting { 1.05 } else { 1.18 })
            && my_def_d > (if was_cutting { 1.05 } else { 1.45 });
        let def_overplaying = my_def_d < 1.55
            && libm::hypot(my_def_xy[0] - rim_xy.0, my_def_xy[1] - rim_xy.1) > dist_rim + 0.25;
        // 无球防守人径向动量读解（180° 对称）：供 V-Cut 外弹与反跑空切博弈使用
        let (to_rim_ux, to_rim_uy) = if dist_rim > 0.2 {
            (
                (rim_xy.0 - my_xy[0]) / dist_rim,
                (rim_xy.1 - my_xy[1]) / dist_rim,
            )
        } else {
            (attack_dir, 0.0)
        };
        let def_v_rim = if my_def_slot != 0xFF && belief.actors[usize::from(my_def_slot)].active {
            let ds = &belief.actors[usize::from(my_def_slot)];
            ds.vel_xy[0] * to_rim_ux + ds.vel_xy[1] * to_rim_uy
        } else {
            0.0
        };
        let def_chasing_out = my_def_d < 2.2 && def_v_rim < -1.35;
        // V-Cut 外弹：防守人重心正朝篮筐追防/顶防切入时，外线射手急停反弹出三分弧顶/翼侧制造接球空间（不抢占正在执行的挡拆掩护）
        if harness.intent.kind != IntentKind::SetScreen
            && coach.slot_roles[slot % 5] != OffensiveRole::RollBig
            && three_attr >= 0.68
            && (3.5..=8.6).contains(&dist_rim)
            && my_def_d < 2.15
            && def_v_rim > 1.35
            && my_xy[0] * attack_dir > 0.2
        {
            let pop_r = self.geom.three_arc_radius_m + 0.35;
            let (pop_x, pop_y) =
                nav_bounds.clamp(rim_xy.0 - to_rim_ux * pop_r, rim_xy.1 - to_rim_uy * pop_r);
            let commit_scale = (((def_v_rim - 1.35) / 2.5) as f32).clamp(0.0, 1.0);
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: my_def_slot,
                target_xy: [pop_x, pop_y],
                expected_value: 0.86 + three_attr * 0.22 + commit_scale * 0.16,
                spacing_value: 0.16,
                coach_alignment: coach.spacing_bias * 0.14,
                risk_cost: 0.06,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }
        // 检测队友是否正在为我设无球掩护（Pin-Down / Split / Flare）
        let mut offball_screen_xy: Option<[f64; 2]> = None;
        for p in 0..5 {
            let s = off_idx * 5 + p;
            if s == slot || !belief.actors[s].active {
                continue;
            }
            let ts = &belief.actors[s];
            if ts.signal_cue == PublicCue::OffBallScreen as u8
                && ts.signal_target_slot == slot as u8
            {
                offball_screen_xy = Some(ts.pos_xy);
                break;
            }
        }
        let h_dist_rim_cut = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        let handler_in_post_or_elbow = has_handler
            && (belief.actors[handler_slot].action_cue == PlayerActionState::PostBackdown as u8
                || (coach.slot_roles[handler_slot % 5] == OffensiveRole::HighPostHub
                    && (3.0..=6.8).contains(&h_dist_rim_cut)));
        let split_45_cut = handler_in_post_or_elbow
            && my_xy[0] * attack_dir > 0.5
            && (4.2..=8.8).contains(&dist_rim)
            && my_def_d > 1.25;
        let weak_side_drive_cut = has_handler
            && handler_is_driving
            && h_dist_rim_cut < 5.6
            && (my_xy[1] * handler_xy[1] < -0.5)
            && my_def_d > 1.85;
        if dist_rim > 2.6
            && dist_rim < 9.5
            && (paint_crowd <= 1 || offball_screen_xy.is_some())
            && (def_turned_head
                || def_overplaying
                || def_chasing_out
                || offball_screen_xy.is_some()
                || split_45_cut
                || weak_side_drive_cut)
        {
            let head_bonus = if def_turned_head {
                ((def_look_away - 1.0) as f32 * 0.36).clamp(0.15, 0.55)
            } else {
                0.0
            };
            let backdoor_bonus = if def_overplaying {
                0.35_f32
            } else if def_chasing_out {
                0.28_f32
            } else {
                0.0
            };
            let tactical_cut_bonus = if offball_screen_xy.is_some() {
                0.34_f32
            } else if split_45_cut {
                0.24_f32
            } else if weak_side_drive_cut {
                0.22_f32
            } else {
                0.0
            };
            let (cut_x, cut_y) = if let Some(sxy) = offball_screen_xy {
                // 绕无球掩护兜出：强三分射手兜向三分弧顶/翼侧接球投，终结型切向篮筐
                if three_attr >= 0.74 {
                    let y_sgn = if sxy[1] > 1.0e-6 {
                        1.0
                    } else if sxy[1] < -1.0e-6 {
                        -1.0
                    } else {
                        attack_dir
                    };
                    nav_bounds.clamp(
                        rim_xy.0 - attack_dir * (self.geom.three_arc_radius_m + 0.35),
                        (sxy[1] - y_sgn * 1.35)
                            .clamp(-nav_bounds.max_y + 0.6, nav_bounds.max_y - 0.6),
                    )
                } else {
                    nav_bounds.clamp(
                        rim_xy.0 - attack_dir * 1.55,
                        (sxy[1] * 0.30).clamp(-1.8, 1.8),
                    )
                }
            } else {
                nav_bounds.clamp(
                    rim_xy.0 - attack_dir * 1.45,
                    (my_xy[1] * 0.22).clamp(-1.8, 1.8),
                )
            };
            let cut_target = [cut_x, cut_y];
            out.push(Affordance {
                kind: IntentKind::Cut,
                target_slot: my_def_slot,
                target_xy: cut_target,
                expected_value: 0.70
                    + fin_attr * 0.26
                    + speed_attr * 0.14
                    + head_bonus
                    + backdoor_bonus
                    + tactical_cut_bonus
                    + (1.0 - adv.rim_protection_index) * 0.16,
                spacing_value: 0.12,
                coach_alignment: coach.paint_attack_bias * 0.12,
                risk_cost: 0.10,
                commit_ticks: 7,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 2 & 3. SetScreen（主动设障）、掩护后 Roll/PopOut 与非掩护态 PopOut
        let screen_completed = self.push_off_ball_screen_and_pop(
            slot,
            roster,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            handler_slot,
            has_handler,
            handler_xy,
            handler_is_driving,
            paint_crowd,
            three_attr,
            fin_attr,
            str_attr,
            speed_attr,
            height_cm,
            adv.clock_urgency,
            no_adv_against_wall,
            out,
        );

        // 4 & 5. 共享空间文法（4! 互斥槽位）+ 进攻战术选位 Relocate 与 HoldSpace
        self.push_off_ball_spacing_and_hold(
            slot,
            roster,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            my_xy,
            nav_bounds,
            dist_rim,
            handler_slot,
            has_handler,
            handler_xy,
            handler_is_driving,
            nearest_mate_d,
            nearest_mate_xy,
            three_attr,
            str_attr,
            height_cm,
            screen_completed,
            out,
        );
    }

    fn try_push_off_ball_meet_pass(
        &self,
        slot: usize,
        off_idx: usize,
        nav_bounds: PlayableBounds,
        out: &mut AffordanceSet,
    ) -> bool {
        let belief = &self.player_harnesses[slot].belief;
        if belief.ball.in_flight && !belief.ball.is_shot {
            if let Some((est_slot, raw_meet_xy)) = belief
                .ball
                .estimate_pass_receiver_meet_point(&belief.actors, off_idx)
            {
                if est_slot == slot {
                    let (mx, my) = nav_bounds.clamp(raw_meet_xy[0], raw_meet_xy[1]);
                    out.push(Affordance {
                        kind: IntentKind::Relocate,
                        target_slot: slot as u8,
                        target_xy: [mx, my],
                        expected_value: 2.35,
                        spacing_value: 0.55,
                        coach_alignment: 0.45,
                        risk_cost: 0.02,
                        commit_ticks: 2,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::SHOT_RELEASED,
                    });
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn try_push_off_ball_rebound_or_transition(
        &self,
        slot: usize,
        off_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        dist_rim: f64,
        reb_attr: f32,
        hustle_attr: f32,
        vert_attr: f32,
        height_cm: f32,
        snap: &crate::config_ir::CompiledPlayerSnapshot,
        out: &mut AffordanceSet,
    ) -> bool {
        let belief = &self.player_harnesses[slot].belief;
        let coach = &self.coach_intents[off_idx];
        let mut shooter_slot_opt: Option<usize> = None;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            if is_shooting_action_cue(belief.actors[t_slot].action_cue) {
                shooter_slot_opt = Some(t_slot);
                break;
            }
        }
        let is_rebound_scramble = self.state.game_phase == crate::enums::GamePhase::ReboundScramble;
        if !(belief.ball.is_shot || is_rebound_scramble || shooter_slot_opt.is_some()) {
            return false;
        }
        let shooter_y = shooter_slot_opt
            .map(|s| belief.actors[s].pos_xy[1])
            .unwrap_or(belief.ball.pos_xy[1]);
        // 长篮板天然偏向投篮弱侧；检查已有多少队友在近框冲板区（纯 WorldBelief 感知），防 5 人堆叠
        let mut mates_near_glass = 0u8;
        let mut weak_side_occupied = false;
        let weak_sign = if shooter_y >= 0.4 {
            -1.0
        } else if shooter_y <= -0.4 || my_xy[1] >= 0.0 {
            1.0
        } else {
            -1.0
        };
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || Some(t_slot) == shooter_slot_opt || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let td_rim = libm::hypot(rim_xy.0 - ts.pos_xy[0], rim_xy.1 - ts.pos_xy[1]);
            let moving_to_rim = ((rim_xy.0 - ts.pos_xy[0]) * ts.vel_xy[0]
                + (rim_xy.1 - ts.pos_xy[1]) * ts.vel_xy[1])
                / td_rim.max(0.2)
                > 1.4;
            if td_rim < 3.6 || (moving_to_rim && td_rim + 0.5 < dist_rim) {
                mates_near_glass += 1;
                if ts.pos_xy[1] * weak_sign > 0.2 {
                    weak_side_occupied = true;
                }
            }
        }
        let crash_side = if weak_side_occupied {
            -weak_sign
        } else {
            weak_sign
        };
        let crash_y = crash_side * 1.55;
        let (crash_x, crash_y) = nav_bounds.clamp(rim_xy.0 - attack_dir * 1.55, crash_y);
        let my_role = coach.slot_roles[slot % 5];
        let glass_skill = reb_attr * 0.56 + hustle_attr * 0.24 + vert_attr * 0.20;
        let proximity_bonus = ((7.2 - dist_rim).max(0.0) as f32 / 5.8) * 0.34;
        let crowd_glass_pen = if mates_near_glass >= 2 {
            0.70_f32
        } else if mates_near_glass == 1 && reb_attr < 0.62 {
            0.34_f32
        } else {
            0.0
        };
        let loose_going_oob_off_opp = is_rebound_scramble
            && self
                .state
                .ball
                .last_touched_by_slot
                .is_some_and(|s| usize::from(s) / 5 != off_idx)
            && !feasibility::is_loose_ball_playable_inbounds(
                &self.geom,
                belief.ball.pos_xy,
                belief.ball.vel_xy,
                0.45,
                0.25,
            );
        let role_crash_bonus = match my_role {
            OffensiveRole::RollBig => 0.22_f32,
            OffensiveRole::HighPostHub => 0.14_f32,
            OffensiveRole::PrimaryInitiator | OffensiveRole::MovementShooter => -0.18_f32,
            OffensiveRole::CornerSpacer => -0.08_f32,
            _ => 0.0_f32,
        };
        let role_back_bonus = match my_role {
            OffensiveRole::PrimaryInitiator
            | OffensiveRole::MovementShooter
            | OffensiveRole::CornerSpacer => 0.10_f32,
            _ => 0.0_f32,
        };
        let crash_ev = if loose_going_oob_off_opp {
            0.05
        } else {
            0.42 + glass_skill * 0.68 + proximity_bonus + role_crash_bonus - crowd_glass_pen
        };
        let back_ev = 0.54
            + (1.0 - reb_attr) * 0.40
            + ((dist_rim - 4.2).max(0.0) as f32 / 5.0).clamp(0.0, 0.36)
            + role_back_bonus;
        // 连续回防目标生成（零位置号特判）：基于护框/速度属性、当前站位与 WorldBelief 队友排斥
        let blk_attr = f32::from(snap.attributes[AttrIdx::Block]) / 99.0;
        let rim_anchor =
            (blk_attr * 0.55 + ((height_cm - 190.0) / 30.0).clamp(0.0, 1.0) * 0.45).clamp(0.0, 1.0);
        let raw_back_x =
            -attack_dir * self.geom.half_length_m * (0.06 + 0.34 * f64::from(rim_anchor));
        let mut raw_back_y = my_xy[1] * (0.72 - 0.30 * f64::from(rim_anchor));
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let txy = belief.actors[t_slot].pos_xy;
            let dy = raw_back_y - txy[1];
            if libm::fabs(dy) < 3.0 {
                let push_sign = if dy > 0.05 || (libm::fabs(dy) <= 0.05 && slot > t_slot) {
                    1.0
                } else {
                    -1.0
                };
                raw_back_y += push_sign * (3.0 - libm::fabs(dy)) * 0.55;
            }
        }
        let (back_x, back_y) = nav_bounds.clamp(raw_back_x, raw_back_y);
        out.push(Affordance {
            kind: IntentKind::CrashBoard,
            target_slot: 0xFF,
            target_xy: [crash_x, crash_y],
            expected_value: crash_ev,
            spacing_value: 0.06,
            coach_alignment: coach.paint_attack_bias * 0.14,
            risk_cost: 0.10,
            commit_ticks: 8,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::BALL_OWNER_CHANGED,
        });
        out.push(Affordance {
            kind: IntentKind::TransitionBack,
            target_slot: 0xFF,
            target_xy: [back_x, back_y],
            expected_value: back_ev,
            spacing_value: 0.12,
            coach_alignment: (1.0 - coach.paint_attack_bias) * 0.12,
            risk_cost: 0.04,
            commit_ticks: 6,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::ARRIVED_TARGET,
        });
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn push_off_ball_screen_and_pop(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        dist_rim: f64,
        handler_slot: usize,
        has_handler: bool,
        handler_xy: [f64; 2],
        handler_is_driving: bool,
        paint_crowd: usize,
        three_attr: f32,
        fin_attr: f32,
        str_attr: f32,
        speed_attr: f32,
        height_cm: f32,
        clock_urgency: f32,
        no_adv_against_wall: f32,
        out: &mut AffordanceSet,
    ) -> bool {
        let harness = &self.player_harnesses[slot];
        let belief = &harness.belief;
        let coach = &self.coach_intents[off_idx];
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_role = coach.slot_roles[slot % 5];
        let roll_pref = (snap.tendencies.pnr_roll_vs_pop as f32).clamp(0.0, 1.0);
        let pop_pref = 1.0 - roll_pref;

        // 2. SetScreen（主动设障）与掩护后自然空间分离（Roll 顺下 / PopOut 外弹，纯物理与感知条件，无硬定时）
        let was_screening = harness.intent.kind == IntentKind::SetScreen;
        let dist_to_handler = libm::hypot(handler_xy[0] - my_xy[0], handler_xy[1] - my_xy[1]);
        let h_dist_rim = libm::hypot(rim_xy.0 - handler_xy[0], rim_xy.1 - handler_xy[1]);
        // 找持球人的最近防守人（从自身 WorldBelief）
        let mut h_def_d = 99.0_f64;
        let mut h_def_xy = handler_xy;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d = libm::hypot(ds.pos_xy[0] - handler_xy[0], ds.pos_xy[1] - handler_xy[1]);
            if d < h_def_d {
                h_def_d = d;
                h_def_xy = ds.pos_xy;
            }
        }
        let is_holding_screen =
            self.state.players[usize::from(roster)].action_state == PlayerActionState::SetScreen;
        let is_offball_screen =
            was_screening && has_handler && harness.intent.target_slot != handler_slot as u8;
        // 仅在真正站定掩护后累积有效停留时长（避免把 7m 外跑位接近时间算作站定）
        let held_long_enough = if is_offball_screen {
            is_holding_screen && harness.intent.elapsed_ticks >= 12
        } else {
            is_holding_screen
                && (self.state.screen_ready_ticks[off_idx] >= 5
                    || harness.intent.elapsed_ticks >= 14)
        };
        let screen_contacted = self.state.play_screen_contact_ds[off_idx] >= 5
            || (is_holding_screen
                && held_long_enough
                && self.state.players[usize::from(roster)].contact_recovery_ticks > 0);
        let handler_used_or_left = !is_offball_screen
            && held_long_enough
            && ((handler_is_driving && dist_to_handler > 2.2)
                || (is_holding_screen && dist_to_handler > 3.8));
        let offball_screen_done = is_offball_screen && held_long_enough;
        let screen_value_lost = !has_handler
            || (!is_offball_screen
                && is_holding_screen
                && held_long_enough
                && (h_dist_rim < 4.2 || h_def_d > 2.75));
        let screen_completed = was_screening
            && (screen_contacted
                || handler_used_or_left
                || offball_screen_done
                || screen_value_lost);

        // 动态 PopOut 目标点：基于 self.geom.three_arc_radius_m 与球员自身三分射程动态计算
        let pop_r =
            self.geom.three_arc_radius_m + 0.35 + f64::from((three_attr - 0.65).max(0.0)) * 0.65;
        let pop_angle = 0.62_f64; // ~35.5° 翼侧弧线外弹
        let pop_dx = pop_r * libm::cos(pop_angle);
        let pop_dy = (pop_r * libm::sin(pop_angle)).min(nav_bounds.max_y - 0.35);
        let dynamic_pop_target = |side_sign: f64| -> [f64; 2] {
            let (px, py) = nav_bounds.clamp(rim_xy.0 - attack_dir * pop_dx, side_sign * pop_dy);
            [px, py]
        };

        if screen_completed {
            // 纯基于 WorldBelief 读解挡拆防守覆盖：
            // 1) 持球人遭遇双人夹击/高延误（>=2 名防守人在 2.65m 内）-> 掩护人短顺下至罚球线钉子位（Short Roll 4打3 接应）
            // 2) 自身最近防守人明显沉退护筐（Drop）-> 具备投射能力的掩护人优先外弹三分（Pick-and-Pop）
            let mut d1_on_ball = 99.0_f64;
            let mut d2_on_ball = 99.0_f64;
            let mut nearest_scr_def_d = 99.0_f64;
            let mut nearest_scr_def_rim = 99.0_f64;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                if has_handler {
                    let dh = libm::hypot(ds.pos_xy[0] - handler_xy[0], ds.pos_xy[1] - handler_xy[1]);
                    if dh < d1_on_ball {
                        d2_on_ball = d1_on_ball;
                        d1_on_ball = dh;
                    } else if dh < d2_on_ball {
                        d2_on_ball = dh;
                    }
                }
                let d_me = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
                if d_me < nearest_scr_def_d {
                    nearest_scr_def_d = d_me;
                    nearest_scr_def_rim =
                        libm::hypot(rim_xy.0 - ds.pos_xy[0], rim_xy.1 - ds.pos_xy[1]);
                }
            }
            // C⁰ 连续夹击识别：按持球人第二近防守人距离 d2_on_ball 在 [2.3m, 3.0m] 间平滑过渡
            let blitz_blend = if !is_offball_screen && has_handler {
                ((3.0 - d2_on_ball) / 0.7).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let defense_dropping = !is_offball_screen
                && nearest_scr_def_d > 1.85
                && nearest_scr_def_rim + 0.85 < dist_rim;

            // 掩护接触或持球人绕出后立刻顺下（Deep Roll / Short Roll 连续插值）或外弹（PopOut）：
            // 允许禁区 <=1 名护框者（或遭遇夹击需要短顺下接应）时依然顺下冲击篮筐/短顺下
            if paint_crowd <= 1 || blitz_blend > 0.25 {
                let short_roll_depth =
                    (self.geom.paint_length_m - self.geom.rim_offset_m + 0.15).max(3.85);
                let short_x = rim_xy.0 - attack_dir * short_roll_depth;
                let short_y = (handler_xy[1] * 0.15).clamp(-1.2, 1.2);
                let deep_x = rim_xy.0 - attack_dir * 1.65;
                let deep_y = if my_xy[1] > 1.0e-6 {
                    1.35
                } else if my_xy[1] < -1.0e-6 {
                    -1.35
                } else {
                    1.35 * attack_dir
                };
                let (rx, ry) = nav_bounds.clamp(
                    deep_x * (1.0 - blitz_blend) + short_x * blitz_blend,
                    deep_y * (1.0 - blitz_blend) + short_y * blitz_blend,
                );
                let roll_target = [rx, ry];
                let crowd_pen = if paint_crowd == 1 {
                    -0.08_f32 * (1.0 - blitz_blend as f32)
                } else {
                    0.0_f32
                };
                let short_roll_bonus = 0.16_f32 * (blitz_blend as f32);
                out.push(Affordance {
                    kind: IntentKind::Cut,
                    target_slot: 0xFF,
                    target_xy: roll_target,
                    expected_value: 1.14
                        + fin_attr * 0.26
                        + (1.0 - three_attr) * 0.14
                        + roll_pref * 0.18
                        + short_roll_bonus
                        + crowd_pen
                        + match my_role {
                            OffensiveRole::RollBig => 0.18_f32,
                            OffensiveRole::PopStretchBig => -0.10_f32,
                            _ => 0.0_f32,
                        },
                    spacing_value: 0.24,
                    coach_alignment: coach.paint_attack_bias * 0.16,
                    risk_cost: 0.06,
                    commit_ticks: 7,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
            let pref_sign = if my_xy[1] > 1.0e-6 { 1.0 } else if my_xy[1] < -1.0e-6 { -1.0 } else { attack_dir };
            let pref_pop = dynamic_pop_target(pref_sign);
            let alt_pop = dynamic_pop_target(-pref_sign);
            let is_pop_clear = |pt: [f64; 2]| -> bool {
                (0..5).all(|p| {
                    let s = off_idx * 5 + p;
                    s == slot
                        || !belief.actors[s].active
                        || libm::hypot(
                            belief.actors[s].pos_xy[0] - pt[0],
                            belief.actors[s].pos_xy[1] - pt[1],
                        ) > 3.4
                })
            };
            let pop_xy = if is_pop_clear(pref_pop) {
                pref_pop
            } else if is_pop_clear(alt_pop) {
                alt_pop
            } else {
                pref_pop
            };
            let drop_pop_bonus = if defense_dropping && three_attr >= 0.68 {
                0.18_f32
            } else {
                0.0_f32
            };
            out.push(Affordance {
                kind: IntentKind::PopOut,
                target_slot: 0xFF,
                target_xy: pop_xy,
                expected_value: 1.12
                    + three_attr * 0.34
                    + pop_pref * 0.22
                    + drop_pop_bonus
                    + match my_role {
                        OffensiveRole::PopStretchBig => 0.20_f32,
                        OffensiveRole::HighPostHub => 0.08_f32,
                        OffensiveRole::RollBig => -0.24_f32,
                        _ => 0.0_f32,
                    },
                spacing_value: 0.28,
                coach_alignment: coach.spacing_bias * 0.18,
                risk_cost: 0.05,
                commit_ticks: 6,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        } else if has_handler && (!handler_is_driving || h_dist_rim > 6.5) {
            // 仅从自身 FOV 有限 WorldBelief 读取持球人公开掩护手势（视野外不泄漏）
            let handler_belief = &belief.actors[handler_slot];
            let handler_calling_screen = handler_belief.signal_cue == PublicCue::CallScreen as u8;
            let called_me_for_screen =
                handler_calling_screen && handler_belief.signal_target_slot == slot as u8;
            let observer_in_frontcourt = my_xy[0] * attack_dir > 0.0;

            let my_scr_q = screener_quality(snap);
            let is_good_screener = my_scr_q >= 0.44 || height_cm >= 201.0 || str_attr >= 0.72;
            let my_eta = dist_to_handler / (4.5 + f64::from(speed_attr) * 3.5);
            let max_screen_dist = if handler_calling_screen && observer_in_frontcourt {
                8.8
            } else {
                7.8
            };
            // 去中心化去重：若已有可见队友正在设掩护、正紧贴持球人上提掩护，或更优掩护人到达更快，则抑制重复第二掩护人
            let another_screener = (0..5).any(|p| {
                let s = off_idx * 5 + p;
                if s == slot || s == handler_slot || !belief.actors[s].active {
                    return false;
                }
                let ts = &belief.actors[s];
                if ts.action_cue == PlayerActionState::SetScreen as u8 {
                    return true;
                }
                let td_h = libm::hypot(ts.pos_xy[0] - handler_xy[0], ts.pos_xy[1] - handler_xy[1]);
                let approach_v = if td_h > 0.25 {
                    ((handler_xy[0] - ts.pos_xy[0]) * ts.vel_xy[0]
                        + (handler_xy[1] - ts.pos_xy[1]) * ts.vel_xy[1])
                        / td_h
                } else {
                    0.0
                };
                if td_h < 2.6 && approach_v > 1.2 && td_h + 0.4 < dist_to_handler {
                    return true;
                }
                // 若持球人明确点名自己设掩护，不被其他未设掩护的队友仅凭轻微距离优势压制
                if called_me_for_screen {
                    return false;
                }
                // 若持球人明确点名了另一名可见且在合理距离内的队友，优先让被点名者上提设掩护
                if handler_calling_screen
                    && handler_belief.signal_target_slot == s as u8
                    && td_h < max_screen_dist
                {
                    return true;
                }
                let tr = self.state.team_states[off_idx].active_lineup_slots[p];
                if tr == ROSTER_IDX_NONE {
                    return false;
                }
                let t_snap = &self.teams[off_idx].players[usize::from(tr) % 15];
                let t_scr_q = screener_quality(t_snap);
                let t_is_good = t_scr_q >= 0.44
                    || (t_snap.physical.height_cm as f32) >= 201.0
                    || f32::from(t_snap.attributes[AttrIdx::Strength]) / 99.0 >= 0.72;
                if !t_is_good {
                    return false;
                }
                let t_spd = f32::from(t_snap.attributes[AttrIdx::TopSpeed]) / 99.0;
                let t_eta = td_h / (4.5 + f64::from(t_spd) * 3.5);
                t_eta + 0.08 < my_eta
                    || (libm::fabs(t_eta - my_eta) <= 0.08
                        && (t_scr_q > my_scr_q + 0.04
                            || (libm::fabs(f64::from(t_scr_q - my_scr_q)) <= 0.04 && s < slot)))
            });
            let max_h_def_d = if handler_calling_screen && observer_in_frontcourt {
                2.75
            } else if matches!(
                coach.play_concept,
                PlayConcept::HighPnrSpread | PlayConcept::HornsAction
            ) {
                2.45
            } else {
                2.25
            };
            let role_is_screener = matches!(
                my_role,
                OffensiveRole::RollBig | OffensiveRole::PopStretchBig | OffensiveRole::HighPostHub
            );
            let eligible_screener = is_good_screener
                || role_is_screener
                || (called_me_for_screen && observer_in_frontcourt);
            let h_r = self.state.team_states[off_idx].active_lineup_slots[handler_slot % 5];
            let h_three_attr = if h_r != ROSTER_IDX_NONE {
                f32::from(
                    self.teams[off_idx].players[usize::from(h_r) % 15].attributes
                        [AttrIdx::ThreePoint],
                ) / 99.0
            } else {
                0.50
            };
            let break_dx_from_rim =
                (self.geom.corner_break_dx() - self.geom.rim_offset_m).max(1.25);
            let h_above_break = (rim_xy.0 - handler_xy[0]) * attack_dir >= break_dx_from_rim;
            // 持球人具备外线投射威胁或主动要挡拆时，内线才上提设弧顶持球掩护（否则防守直接绕下堆禁区）
            let handler_screen_worthy =
                h_three_attr >= 0.48 || (handler_calling_screen && observer_in_frontcourt);
            let screen_cd = if called_me_for_screen { 10 } else { 18 };
            let own_screen_ready = harness.last_screen_end_tick == 0
                || self.state.sim_tick >= harness.last_screen_end_tick.saturating_add(screen_cd);
            let min_screen_dist =
                if called_me_for_screen || harness.intent.kind == IntentKind::SetScreen {
                    0.78
                } else {
                    1.15
                };
            let screen_time_feasible = self.state.shot_clock_ds.unwrap_or(240) >= 38;
            if screen_time_feasible
                && (4.8..=11.5).contains(&h_dist_rim)
                && h_above_break
                && h_def_d < max_h_def_d
                && handler_screen_worthy
                && own_screen_ready
                && dist_to_handler > min_screen_dist
                && dist_to_handler < max_screen_dist
                && !another_screener
                && eligible_screener
            {
                // 掩护位置：采用标准挡拆几何在追防者外侧髋部沿阻挡法线锚定（保持 NBA/FIBA 动态宽度与 180° 对称）
                let rub_sign = crate::tactics::choose_screen_rub_sign(
                    (handler_xy[0], handler_xy[1]),
                    (my_xy[0], my_xy[1]),
                    self.geom.half_width_m,
                );
                let scr_geom = crate::tactics::compute_ball_screen_geometry(
                    (handler_xy[0], handler_xy[1]),
                    (my_xy[0], my_xy[1]),
                    self.state.players[usize::from(roster)].facing_rad,
                    (h_def_xy[0], h_def_xy[1]),
                    rim_xy,
                    rub_sign,
                );
                let (mut screen_x, mut screen_y) =
                    nav_bounds.clamp(scr_geom.anchor_xy.0, scr_geom.anchor_xy.1);
                let s_to_h = libm::hypot(screen_x - handler_xy[0], screen_y - handler_xy[1]);
                if s_to_h < 1.32 && s_to_h > 0.05 {
                    let scale = 1.32 / s_to_h;
                    (screen_x, screen_y) = nav_bounds.clamp(
                        handler_xy[0] + (screen_x - handler_xy[0]) * scale,
                        handler_xy[1] + (screen_y - handler_xy[1]) * scale,
                    );
                }
                let pressure_factor = ((max_h_def_d - h_def_d) / 1.35).clamp(0.0, 1.0) as f32;
                let big_factor = my_scr_q * 0.45;
                let call_screen_ev_boost = if observer_in_frontcourt && called_me_for_screen {
                    0.50_f32
                } else if observer_in_frontcourt && handler_calling_screen {
                    0.34_f32
                } else {
                    0.0
                };
                let concept_screen_bonus = match coach.play_concept {
                    PlayConcept::HighPnrSpread | PlayConcept::HornsAction => 0.18_f32,
                    PlayConcept::SplitAction => 0.08_f32,
                    PlayConcept::FiveOutMotion => 0.04_f32,
                    PlayConcept::FourOutOneIn => 0.02_f32,
                    PlayConcept::PostIso => -0.10_f32,
                };
                let call_screen_align_boost = if observer_in_frontcourt && handler_calling_screen {
                    0.08_f32
                } else {
                    0.0
                };
                out.push(Affordance {
                    kind: IntentKind::SetScreen,
                    target_slot: handler_slot as u8,
                    target_xy: [screen_x, screen_y],
                    expected_value: 0.84
                        + pressure_factor * 0.34
                        + big_factor * 0.68
                        + call_screen_ev_boost
                        + concept_screen_bonus
                        + no_adv_against_wall * 0.30
                        + match my_role {
                            OffensiveRole::RollBig => 0.14_f32,
                            OffensiveRole::PopStretchBig => 0.12_f32,
                            OffensiveRole::HighPostHub => 0.08_f32,
                            OffensiveRole::CornerSpacer | OffensiveRole::MovementShooter
                                if !called_me_for_screen =>
                            {
                                -0.14_f32
                            }
                            _ => 0.0_f32,
                        },
                    spacing_value: 0.12,
                    coach_alignment: coach.screen_bias * 0.22 + call_screen_align_boost,
                    risk_cost: 0.08
                        + (dist_to_handler as f32 * 0.024)
                        + (clock_urgency - 0.45).max(0.0) * 0.40,
                    commit_ticks: 22,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED,
                });
            }
            if own_screen_ready
                && !handler_is_driving
                && observer_in_frontcourt
                && eligible_screener
                && !another_screener
                && h_dist_rim < 9.2
                && h_def_d < 2.45
                && (coach.play_concept == PlayConcept::SplitAction
                    || (h_three_attr >= 0.48
                        && matches!(
                            coach.play_concept,
                            PlayConcept::HornsAction | PlayConcept::FiveOutMotion
                        )))
            {
                // 一等公民无球掩护（Pin-Down / Flare / Split Screen）：
                // 为被紧盯的无球射手（MovementShooter / CornerSpacer）设立物理掩护墙
                let mut best_offball_target: Option<(u8, [f64; 2], f32)> = None;
                for p in 0..5 {
                    let s = off_idx * 5 + p;
                    if s == slot || s == handler_slot || !belief.actors[s].active {
                        continue;
                    }
                    let t_role = coach.slot_roles[p];
                    if !matches!(
                        t_role,
                        OffensiveRole::MovementShooter | OffensiveRole::CornerSpacer
                    ) {
                        continue;
                    }
                    let t_xy = belief.actors[s].pos_xy;
                    if t_xy[0] * attack_dir <= 0.5 {
                        continue;
                    }
                    let d_me_t = libm::hypot(t_xy[0] - my_xy[0], t_xy[1] - my_xy[1]);
                    if !(1.5..=6.2).contains(&d_me_t) {
                        continue;
                    }
                    // 找该射手的最近防守人
                    let mut td_d = 99.0_f64;
                    let mut td_xy = t_xy;
                    for dp in 0..5 {
                        let ds_slot = def_idx * 5 + dp;
                        if !belief.actors[ds_slot].active {
                            continue;
                        }
                        let dd = libm::hypot(
                            belief.actors[ds_slot].pos_xy[0] - t_xy[0],
                            belief.actors[ds_slot].pos_xy[1] - t_xy[1],
                        );
                        if dd < td_d {
                            td_d = dd;
                            td_xy = belief.actors[ds_slot].pos_xy;
                        }
                    }
                    if td_d < 2.25 {
                        let score = (2.25 - td_d) as f32 * 0.25
                            + if t_role == OffensiveRole::MovementShooter {
                                0.14
                            } else {
                                0.04
                            }
                            - (d_me_t as f32 * 0.03);
                        if best_offball_target.is_none_or(|b| score > b.2) {
                            // 合法无球掩护锚点：卡在追防者外侧/兜出侧髋部（距射手 >=1.05m 且向追防者偏移），留出清晰兜出通道
                            let dx_dt = td_xy[0] - t_xy[0];
                            let dy_dt = td_xy[1] - t_xy[1];
                            let d_dt = libm::hypot(dx_dt, dy_dt).max(0.25);
                            let ux_dt = dx_dt / d_dt;
                            let uy_dt = dy_dt / d_dt;
                            let curl_y_sgn = if t_xy[1] > 0.15 {
                                -1.0
                            } else if t_xy[1] < -0.15 {
                                1.0
                            } else {
                                -attack_dir
                            };
                            let mut raw_ax = td_xy[0] + ux_dt * 0.32 - attack_dir * 0.45;
                            let mut raw_ay = td_xy[1] + uy_dt * 0.32 + curl_y_sgn * 0.42;
                            let dx_st = raw_ax - t_xy[0];
                            let dy_st = raw_ay - t_xy[1];
                            let d_st = libm::hypot(dx_st, dy_st);
                            if d_st < 1.05 {
                                let (pux, puy) = if d_st > 0.05 {
                                    (dx_st / d_st, dy_st / d_st)
                                } else {
                                    let fb_len = libm::hypot(-attack_dir, curl_y_sgn);
                                    (-attack_dir / fb_len, curl_y_sgn / fb_len)
                                };
                                raw_ax = t_xy[0] + pux * 1.05;
                                raw_ay = t_xy[1] + puy * 1.05;
                            }
                            let (ax, ay) = nav_bounds.clamp(raw_ax, raw_ay);
                            best_offball_target = Some((s as u8, [ax, ay], score));
                        }
                    }
                }
                if let Some((sh_slot, scr_xy, sh_score)) = best_offball_target {
                    let hub_holding = coach.slot_roles[handler_slot % 5]
                        == OffensiveRole::HighPostHub
                        && (3.0..=6.8).contains(&h_dist_rim);
                    let concept_obs_bonus = match coach.play_concept {
                        PlayConcept::SplitAction => {
                            if hub_holding {
                                0.32_f32
                            } else {
                                0.20_f32
                            }
                        }
                        PlayConcept::HornsAction | PlayConcept::FiveOutMotion => 0.14_f32,
                        _ => 0.04_f32,
                    };
                    out.push(Affordance {
                        kind: IntentKind::SetScreen,
                        target_slot: sh_slot,
                        target_xy: scr_xy,
                        expected_value: 0.78 + my_scr_q * 0.35 + sh_score + concept_obs_bonus,
                        spacing_value: 0.16,
                        coach_alignment: coach.screen_bias * 0.18,
                        risk_cost: 0.08 + (clock_urgency - 0.50).max(0.0) * 0.35,
                        commit_ticks: 14,
                        abort_mask: abort_flags::POSSESSION_CHANGED
                            | abort_flags::BALL_OWNER_CHANGED
                            | abort_flags::PASS_IN_FLIGHT
                            | abort_flags::SHOT_RELEASED,
                    });
                }
            }
        }

        // 3. PopOut（非掩护态的内线外弹接球机会）
        if !screen_completed && dist_rim < 5.5 && three_attr >= 0.70 {
            let pref_sign = if my_xy[1] > 1.0e-6 { 1.0 } else if my_xy[1] < -1.0e-6 { -1.0 } else { attack_dir };
            let pref_pop = dynamic_pop_target(pref_sign);
            let alt_pop = dynamic_pop_target(-pref_sign);
            let is_pop_clear = |pt: [f64; 2]| -> bool {
                (0..5).all(|p| {
                    let s = off_idx * 5 + p;
                    s == slot
                        || !belief.actors[s].active
                        || libm::hypot(
                            belief.actors[s].pos_xy[0] - pt[0],
                            belief.actors[s].pos_xy[1] - pt[1],
                        ) > 3.8
                })
            };
            let chosen_pop = if is_pop_clear(pref_pop) {
                Some(pref_pop)
            } else if is_pop_clear(alt_pop) {
                Some(alt_pop)
            } else {
                None
            };
            if let Some(pop_xy) = chosen_pop {
                out.push(Affordance {
                    kind: IntentKind::PopOut,
                    target_slot: 0xFF,
                    target_xy: pop_xy,
                    expected_value: 0.72
                        + three_attr * 0.30
                        + if my_role == OffensiveRole::PopStretchBig {
                            0.14 + pop_pref * 0.12
                        } else {
                            0.0
                        },
                    spacing_value: 0.22,
                    coach_alignment: coach.spacing_bias * 0.16,
                    risk_cost: 0.06,
                    commit_ticks: 6,
                    abort_mask: abort_flags::POSSESSION_CHANGED
                        | abort_flags::BALL_OWNER_CHANGED
                        | abort_flags::PASS_IN_FLIGHT
                        | abort_flags::SHOT_RELEASED
                        | abort_flags::ARRIVED_TARGET,
                });
            }
        }
        screen_completed
    }

    #[allow(clippy::too_many_arguments)]
    fn push_off_ball_spacing_and_hold(
        &self,
        slot: usize,
        roster: u8,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        rim_xy: (f64, f64),
        my_xy: [f64; 2],
        nav_bounds: PlayableBounds,
        dist_rim: f64,
        handler_slot: usize,
        has_handler: bool,
        handler_xy: [f64; 2],
        handler_is_driving: bool,
        nearest_mate_d: f64,
        nearest_mate_xy: [f64; 2],
        three_attr: f32,
        str_attr: f32,
        height_cm: f32,
        screen_completed: bool,
        out: &mut AffordanceSet,
    ) {
        let belief = &self.player_harnesses[slot].belief;
        let coach = &self.coach_intents[off_idx];
        let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
        let my_role = coach.slot_roles[slot % 5];
        let zone_34 = (snap.tendencies.zone_weights[3] + snap.tendencies.zone_weights[4]) as f32;
        let handler_in_corner = has_handler && is_in_corner_trap(&self.geom, handler_xy);

        // 4. 连续空间势场（替代 7 点离散撞车）：
        //    结合“队友强烈排斥(<3.6m) + 路径防穿插 + 突破走廊让道 + 防守空位 + 传球视线 + 己方 CoachIntent”做连续局部/全场优选。
        let h_to_rim_x = rim_xy.0 - handler_xy[0];
        let h_to_rim_y = rim_xy.1 - handler_xy[1];
        let h_to_rim_len = libm::hypot(h_to_rim_x, h_to_rim_y).max(0.2);
        let h_ux = h_to_rim_x / h_to_rim_len;
        let h_uy = h_to_rim_y / h_to_rim_len;

        let eval_spot_potential = |cand_xy: [f64; 2], check_path_and_claim: bool| -> (f32, f64) {
            let my_d_to_spot = libm::hypot(cand_xy[0] - my_xy[0], cand_xy[1] - my_xy[1]);
            let mut min_m = 99.0_f64;
            let mut claimed_pen = 0.0_f32;
            let mut path_cross_pen = 0.0_f32;
            let move_ux = if my_d_to_spot > 0.2 {
                (cand_xy[0] - my_xy[0]) / my_d_to_spot
            } else {
                0.0
            };
            let move_uy = if my_d_to_spot > 0.2 {
                (cand_xy[1] - my_xy[1]) / my_d_to_spot
            } else {
                0.0
            };

            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !belief.actors[t_slot].active {
                    continue;
                }
                let ts = &belief.actors[t_slot];
                let d_now = libm::hypot(ts.pos_xy[0] - cand_xy[0], ts.pos_xy[1] - cand_xy[1]);
                let fut_x = ts.pos_xy[0] + ts.vel_xy[0] * 0.55;
                let fut_y = ts.pos_xy[1] + ts.vel_xy[1] * 0.55;
                let d_fut = libm::hypot(fut_x - cand_xy[0], fut_y - cand_xy[1]);
                let d_eff = d_now.min(d_fut);
                if d_eff < min_m {
                    min_m = d_eff;
                }
                // 空间归属对称破缺（近距强归属 + 远距相对到达距离/ETA 平滑破缺，避免多名后场无球队友扎堆同一点）
                if check_path_and_claim {
                    if d_eff < 4.8 {
                        if d_eff + 0.45 < my_d_to_spot {
                            claimed_pen = claimed_pen.max(0.80);
                        } else if libm::fabs(d_eff - my_d_to_spot) <= 0.45 && t_slot < slot {
                            claimed_pen = claimed_pen.max(0.62);
                        }
                    } else if my_d_to_spot > 4.8 {
                        if d_eff + 0.60 < my_d_to_spot {
                            let rel_pen = (((my_d_to_spot - d_eff) / 3.5).clamp(0.18, 0.55)) as f32;
                            claimed_pen = claimed_pen.max(rel_pen);
                        } else if libm::fabs(d_eff - my_d_to_spot) <= 0.60 && t_slot < slot {
                            claimed_pen = claimed_pen.max(0.38);
                        }
                    }
                }
                // 路径防穿插：移动线段若穿过任意队友 < 2.25m 气泡，重罚以彻底杜绝无球跑位穿人拥挤
                if check_path_and_claim && my_d_to_spot > 1.2 {
                    let vx = ts.pos_xy[0] - my_xy[0];
                    let vy = ts.pos_xy[1] - my_xy[1];
                    let proj = vx * move_ux + vy * move_uy;
                    if proj > 0.3 && proj < my_d_to_spot - 0.3 {
                        let perp = libm::fabs(vx * move_uy - vy * move_ux);
                        if perp < 2.25 {
                            path_cross_pen =
                                path_cross_pen.max(((2.25 - perp) as f32 * 0.65).min(1.10));
                        }
                    }
                }
            }
            let crowd_pen = if min_m < 3.8 {
                let x = ((3.8 - min_m) / 1.8) as f32;
                (x * x * 1.45).min(2.40)
            } else {
                0.0
            };
            let drive_corridor_pen = if in_drive_corridor(
                handler_is_driving,
                handler_xy,
                h_ux,
                h_uy,
                h_to_rim_len,
                cand_xy,
            ) {
                1.15_f32
            } else {
                0.0
            };

            // 与最近防守人的空位程度
            let mut min_def_at_spot = 99.0_f64;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &belief.actors[d_slot];
                if ds.active {
                    let dd = libm::hypot(ds.pos_xy[0] - cand_xy[0], ds.pos_xy[1] - cand_xy[1]);
                    if dd < min_def_at_spot {
                        min_def_at_spot = dd;
                    }
                }
            }
            let open_bonus = (((min_def_at_spot - 1.1) / 2.2).clamp(0.0, 1.0) as f32) * 0.22;

            let c_dist_rim = libm::hypot(rim_xy.0 - cand_xy[0], rim_xy.1 - cand_xy[1]);
            let c_in_backcourt = cand_xy[0] * attack_dir <= 0.5;
            let c_max_3 = (self.geom.three_arc_radius_m + 1.45).max(8.4);
            let c_is_three = self
                .geom
                .is_in_frontcourt_three_range(cand_xy[0], cand_xy[1], attack_dir, c_max_3);
            let is_big_frame = height_cm >= 201.0 || str_attr >= 0.72;
            let elbow_x = rim_xy.0
                - attack_dir * (self.geom.paint_length_m - self.geom.rim_offset_m + 0.35).max(3.8);
            let elbow_y = (self.geom.paint_width_m * 0.5 + 0.25).min(nav_bounds.max_y - 0.5);
            let corner_y_ref = (self.geom.corner_three_dist_m + 0.20)
                .min(self.geom.half_width_m - 0.55)
                .min(nav_bounds.max_y);
            let at_elbow =
                libm::hypot(cand_xy[0] - elbow_x, libm::fabs(cand_xy[1]) - elbow_y) < 1.35;
            let at_corner = c_is_three && libm::fabs(cand_xy[1]) > corner_y_ref - 1.35;
            let at_dunker = c_dist_rim < self.geom.restricted_area_radius_m + 1.55
                && libm::fabs(cand_xy[1]) > 1.1;
            let concept_fit = if c_in_backcourt {
                0.0_f32
            } else {
                match coach.play_concept {
                    PlayConcept::FiveOutMotion => {
                        if c_is_three {
                            0.10
                        } else if c_dist_rim < 3.4 && three_attr >= 0.55 {
                            -0.12
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::HighPnrSpread => {
                        if (is_big_frame
                            && (5.2..=8.2).contains(&c_dist_rim)
                            && libm::fabs(cand_xy[1]) < 3.0)
                            || (!is_big_frame && at_corner)
                        {
                            0.10
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::HornsAction => {
                        if is_big_frame && at_elbow {
                            0.18
                        } else if !is_big_frame && at_corner {
                            0.12
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::FourOutOneIn => {
                        if three_attr < 0.64 && at_dunker {
                            0.16
                        } else if three_attr >= 0.64 && c_is_three {
                            0.10
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::SplitAction => {
                        if my_role == OffensiveRole::HighPostHub && at_elbow {
                            0.24
                        } else if matches!(
                            my_role,
                            OffensiveRole::MovementShooter | OffensiveRole::CornerSpacer
                        ) && c_is_three
                        {
                            0.12
                        } else if my_role == OffensiveRole::RollBig && at_dunker {
                            0.10
                        } else {
                            0.0
                        }
                    }
                    PlayConcept::PostIso => {
                        if matches!(my_role, OffensiveRole::RollBig | OffensiveRole::HighPostHub)
                            && at_dunker
                        {
                            0.16
                        } else if c_is_three {
                            0.10
                        } else {
                            0.0
                        }
                    }
                }
            };
            // 角色无球空间落位偏置（结合 zone_weights[3]+zone_weights[4]）
            let role_spot_bias = if c_in_backcourt {
                0.0_f32
            } else {
                match my_role {
                    OffensiveRole::HighPostHub => {
                        if at_elbow {
                            0.16_f32
                        } else {
                            0.0
                        }
                    }
                    OffensiveRole::MovementShooter => {
                        if c_is_three {
                            0.08_f32 + (zone_34 * 0.16).clamp(0.0, 0.12)
                        } else {
                            -0.06_f32
                        }
                    }
                    OffensiveRole::CornerSpacer => {
                        if at_corner {
                            0.15_f32
                        } else if c_is_three {
                            0.06_f32
                        } else {
                            -0.08_f32
                        }
                    }
                    OffensiveRole::PopStretchBig => {
                        if c_is_three && !at_corner {
                            0.12_f32
                        } else if at_elbow {
                            0.06_f32
                        } else {
                            0.0
                        }
                    }
                    OffensiveRole::RollBig => {
                        if at_dunker {
                            0.14_f32
                        } else if at_corner {
                            -0.12_f32
                        } else {
                            0.0
                        }
                    }
                    OffensiveRole::PrimaryInitiator | OffensiveRole::SecondaryCreator => {
                        if c_is_three && !at_corner {
                            0.06_f32
                        } else {
                            0.0
                        }
                    }
                }
            };
            // 底角受困接应 & 反同角堆叠：持球人被逼底角时，强惩罚跑入同一底角，奖励拉向同侧翼侧/弧顶提供安全接应角
            let corner_relief_adj = if handler_in_corner && !c_in_backcourt {
                let same_corner = (cand_xy[0] * handler_xy[0] > 0.0)
                    && (cand_xy[1] * handler_xy[1] > 0.0)
                    && is_in_corner_trap(&self.geom, cand_xy);
                let d_to_h = libm::hypot(cand_xy[0] - handler_xy[0], cand_xy[1] - handler_xy[1]);
                let release_valve = (3.8..=8.5).contains(&d_to_h)
                    && libm::fabs(cand_xy[1]) < self.geom.half_width_m - 2.3
                    && cand_xy[0] * attack_dir > 1.0;
                if same_corner {
                    -1.20_f32
                } else if release_valve {
                    0.32_f32
                } else {
                    0.0_f32
                }
            } else {
                0.0_f32
            };
            let role_fit = if c_in_backcourt {
                // 后场位置不具备有效进攻威胁，原地驻守价值严格偏低
                -0.65 - ((c_dist_rim - c_max_3).max(0.0) as f32 * 0.025).min(0.40)
            } else if c_is_three {
                0.24 + three_attr * 0.28
                    + coach.spacing_bias * 0.08
                    + concept_fit
                    + role_spot_bias
                    + corner_relief_adj
            } else if c_dist_rim < self.geom.restricted_area_radius_m + 1.45 && three_attr < 0.64 {
                0.30 + coach.paint_attack_bias * 0.10
                    + concept_fit
                    + role_spot_bias
                    + corner_relief_adj
            } else {
                0.02 + concept_fit + role_spot_bias + corner_relief_adj
            };
            let d_handler = libm::hypot(handler_xy[0] - cand_xy[0], handler_xy[1] - cand_xy[1]);
            let pass_window = if d_handler > 3.6 && d_handler < 11.8 {
                0.14_f32
            } else if d_handler < 2.6 {
                -0.42_f32
            } else {
                -0.14_f32
            };
            // 突破随动几何（一防二应力）：持球人突破或压入中近距离时，自动惩罚传球线被防守人遮挡的落点，
            // 奖励无遮挡且拉开协防角度的空位（自然涌现 Corner Drift / Wing Lift / Dunker-Spot）
            let drive_reaction_adj = if has_handler
                && !c_in_backcourt
                && d_handler > 2.2
                && (handler_is_driving || h_to_rim_len < 6.0)
            {
                let pl_ux = (cand_xy[0] - handler_xy[0]) / d_handler;
                let pl_uy = (cand_xy[1] - handler_xy[1]) / d_handler;
                let mut min_lane_def_spot = 99.0_f64;
                for d_pos in 0..5 {
                    let d_slot = def_idx * 5 + d_pos;
                    let ds = &belief.actors[d_slot];
                    if !ds.active {
                        continue;
                    }
                    let vx = ds.pos_xy[0] - handler_xy[0];
                    let vy = ds.pos_xy[1] - handler_xy[1];
                    let proj = vx * pl_ux + vy * pl_uy;
                    if proj > 0.6 && proj < d_handler - 0.4 {
                        let perp = libm::fabs(vx * pl_uy - vy * pl_ux);
                        if perp < min_lane_def_spot {
                            min_lane_def_spot = perp;
                        }
                    }
                }
                if min_lane_def_spot < 0.95 {
                    -0.18_f32
                } else if min_lane_def_spot >= 1.55 && min_def_at_spot >= 1.85 {
                    0.18_f32
                } else {
                    0.0_f32
                }
            } else {
                0.0_f32
            };
            (
                role_fit + open_bonus + pass_window + drive_reaction_adj
                    - crowd_pen
                    - claimed_pen
                    - path_cross_pen
                    - drive_corridor_pen,
                min_m,
            )
        };

        // M11 共享空间文法：去中心化 4! 互斥槽位分配 + 战术微调点（传球阴影规避与射手拉伸）
        let mut team_three_attrs = [0.68_f32; 5];
        for (o_pos, three_slot) in team_three_attrs.iter_mut().enumerate() {
            let r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
            if r != ROSTER_IDX_NONE {
                *three_slot = f32::from(
                    self.teams[off_idx].players[usize::from(r) % 15].attributes
                        [AttrIdx::ThreePoint],
                ) / 99.0;
            }
        }
        let floor_assign = assign_floor_slot_for_off_ball(
            belief,
            &self.geom,
            coach.play_concept,
            &coach.slot_roles,
            &team_three_attrs,
            slot,
            off_idx,
            def_idx,
            attack_dir,
            rim_xy,
            nav_bounds,
            handler_slot,
            has_handler,
            handler_xy,
            handler_is_driving,
        );
        let assigned_xy = floor_assign.tactical_xy;
        let dist_to_assigned = libm::hypot(assigned_xy[0] - my_xy[0], assigned_xy[1] - my_xy[1]);

        let (cur_spot_val, cur_min_mate) = eval_spot_potential(my_xy, false);
        let my_in_backcourt = my_xy[0] * attack_dir <= 0.5;
        let cur_in_drive_lane = in_drive_corridor(
            handler_is_driving,
            handler_xy,
            h_ux,
            h_uy,
            h_to_rim_len,
            my_xy,
        );
        let spacing = SpacingEval {
            cur_spot_val,
            cur_min_mate,
            my_in_backcourt,
            cur_in_drive_lane,
            need_separate: cur_min_mate < OFF_BALL_SEPARATE_NEED_M,
            in_bad_midrange: !my_in_backcourt
                && dist_rim > 2.6
                && dist_rim < (self.geom.three_arc_radius_m - 0.55)
                && three_attr >= 0.66,
        };

        // 连续空间场候选采样（0 堆分配、0 硬编码锚点表、天然兼容 NBA 与 FIBA）
        let away_dx = my_xy[0] - nearest_mate_xy[0];
        let away_dy = my_xy[1] - nearest_mate_xy[1];
        let away_len = libm::hypot(away_dx, away_dy).max(0.05);
        let (aux, auy) = if nearest_mate_d < 90.0 {
            (away_dx / away_len, away_dy / away_len)
        } else {
            (0.0, if my_xy[1] >= 0.0 { 1.0 } else { -1.0 })
        };
        let clamp_fc = |x: f64, y: f64| -> [f64; 2] {
            let (cx, cy) = nav_bounds.clamp(x, y);
            let x_fc = if attack_dir > 0.0 {
                cx.max(1.0)
            } else {
                cx.min(-1.0)
            };
            [x_fc, cy]
        };
        let sample_arc = |radius: f64, theta_rad: f64| -> [f64; 2] {
            clamp_fc(
                rim_xy.0 - attack_dir * radius * libm::cos(theta_rad),
                radius * libm::sin(theta_rad),
            )
        };
        let arc_r =
            self.geom.three_arc_radius_m + 0.42 + f64::from((three_attr - 0.72).max(0.0)) * 0.45;
        let corner_y = (self.geom.corner_three_dist_m + 0.20)
            .min(self.geom.half_width_m - 0.55)
            .min(nav_bounds.max_y);
        let corner_dx = (self.geom.corner_break_dx() - self.geom.rim_offset_m).clamp(1.25, 2.2);
        let dunk_dx = (self.geom.restricted_area_radius_m + 0.35).max(1.55);
        let dunk_y = (self.geom.paint_width_m * 0.5 + 0.25).min(nav_bounds.max_y - 0.5);
        let elbow_dx = (self.geom.paint_length_m - self.geom.rim_offset_m + 0.35).max(3.8);
        let same_side = if my_xy[1] >= 0.0 { 1.0 } else { -1.0 };

        let candidate_spots: [[f64; 2]; 20] = [
            // 14 个基于 self.geom 与球员射程动态派生的极坐标弧线/底角/肘区/扣篮点采样
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, corner_y),
            clamp_fc(rim_xy.0 - attack_dir * corner_dx, -corner_y),
            sample_arc(arc_r, 1.18),
            sample_arc(arc_r, -1.18),
            sample_arc(arc_r, 0.78),
            sample_arc(arc_r, -0.78),
            sample_arc(arc_r, 0.40),
            sample_arc(arc_r, -0.40),
            sample_arc(arc_r, 0.0),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * dunk_dx, -dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, dunk_y),
            clamp_fc(rim_xy.0 - attack_dir * elbow_dx, -dunk_y),
            sample_arc(arc_r * 0.96, same_side * 1.02),
            // 6 个连续局部梯度/侧滑逃逸点（就近拉开，避免横穿球场）
            clamp_fc(my_xy[0] + aux * 2.2, my_xy[1] + auy * 2.2),
            clamp_fc(my_xy[0] + aux * 3.2, my_xy[1] + auy * 3.2),
            clamp_fc(my_xy[0] - auy * 2.4, my_xy[1] + aux * 2.4),
            clamp_fc(my_xy[0] + auy * 2.4, my_xy[1] - aux * 2.4),
            clamp_fc(my_xy[0] - h_uy * 2.6, my_xy[1] + h_ux * 2.6),
            clamp_fc(my_xy[0] + h_uy * 2.6, my_xy[1] - h_ux * 2.6),
        ];
        let mut best_spot = candidate_spots[0];
        let mut best_spot_val = f32::NEG_INFINITY;
        let move_rate = if spacing.my_in_backcourt {
            0.015_f32
        } else {
            0.055_f32
        };
        let move_cap = if spacing.my_in_backcourt {
            0.42_f32
        } else {
            0.48_f32
        };
        let lateral_rate = if spacing.my_in_backcourt {
            0.042_f32
        } else {
            0.015_f32
        };
        // 优先评估本球员经 4! 分配得到的专属互斥战术槽位（赋予结构一致性加权，彻底杜绝抢位撞车）
        for (a_idx, &a_xy) in [assigned_xy, floor_assign.assigned_slot.xy]
            .iter()
            .enumerate()
        {
            let (val, _) = eval_spot_potential(a_xy, false);
            let move_cost = (libm::hypot(a_xy[0] - my_xy[0], a_xy[1] - my_xy[1]) as f32
                * (move_rate * 0.72))
                .min(move_cap * 0.75);
            let assign_bonus = if a_idx == 0 { 0.58_f32 } else { 0.42_f32 };
            let net = val + assign_bonus - move_cost;
            if net > best_spot_val {
                best_spot_val = net;
                best_spot = a_xy;
            }
        }
        for &c_xy in &candidate_spots {
            let (val, _) = eval_spot_potential(c_xy, true);
            let move_cost = (libm::hypot(c_xy[0] - my_xy[0], c_xy[1] - my_xy[1]) as f32
                * move_rate)
                .min(move_cap);
            let lateral_corridor_cost = libm::fabs(c_xy[1] - my_xy[1]) as f32 * lateral_rate;
            let net = val - move_cost - lateral_corridor_cost;
            if net > best_spot_val {
                best_spot_val = net;
                best_spot = c_xy;
            }
        }
        // 对最优候选点再做一步连续排斥微调，确保远离任意 < 3.4m 队友
        let mut rep_x = 0.0_f64;
        let mut rep_y = 0.0_f64;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let dx = best_spot[0] - ts.pos_xy[0];
            let dy = best_spot[1] - ts.pos_xy[1];
            let d = libm::hypot(dx, dy);
            if d < 3.4 {
                let (ux, uy) = if d > 0.08 {
                    (dx / d, dy / d)
                } else {
                    (0.0, if slot > t_slot { 1.0 } else { -1.0 })
                };
                let push = (3.4 - d) * 0.85;
                rep_x += ux * push;
                rep_y += uy * push;
            }
        }
        if libm::hypot(rep_x, rep_y) > 0.05 {
            best_spot = clamp_fc(best_spot[0] + rep_x, best_spot[1] + rep_y);
        }

        if spacing.my_in_backcourt
            || spacing.need_separate
            || spacing.cur_in_drive_lane
            || spacing.in_bad_midrange
            || (dist_to_assigned > 4.60 && spacing.cur_min_mate < 4.20)
            || best_spot_val > spacing.cur_spot_val + 0.34
        {
            // 刚刚完成掩护分离时，掩护人与持球人天然相距 <2.25m，不应触发 Relocate 紧急疏散去劫持 Roll / PopOut 决策
            let urgency_reloc = if screen_completed {
                0.0_f32
            } else if spacing.cur_min_mate < 2.25 {
                0.92_f32
            } else if spacing.my_in_backcourt {
                0.68_f32
            } else if spacing.cur_min_mate < 2.75 || spacing.cur_in_drive_lane {
                0.62_f32
            } else if spacing.need_separate {
                0.38_f32
            } else {
                0.14_f32
            };
            out.push(Affordance {
                kind: IntentKind::Relocate,
                target_slot: 0xFF,
                target_xy: best_spot,
                expected_value: 0.62 + urgency_reloc + best_spot_val.clamp(-0.20, 0.50),
                spacing_value: 0.24,
                coach_alignment: coach.spacing_bias * 0.14,
                risk_cost: 0.04,
                commit_ticks: 5,
                abort_mask: abort_flags::POSSESSION_CHANGED
                    | abort_flags::BALL_OWNER_CHANGED
                    | abort_flags::PASS_IN_FLIGHT
                    | abort_flags::SHOT_RELEASED
                    | abort_flags::ARRIVED_TARGET,
            });
        }

        // 5. HoldSpace（稳脚拉开牵制）：间距健康 (>= 3.15m) 且不在突破走廊内时稳稳站住（0 摆动！）；拥挤时立刻让位
        let good_spot = !spacing.my_in_backcourt
            && !spacing.need_separate
            && !spacing.cur_in_drive_lane
            && !spacing.in_bad_midrange
            && (self.geom.is_in_frontcourt_three_range(
                my_xy[0],
                my_xy[1],
                attack_dir,
                (self.geom.three_arc_radius_m + 1.55).max(8.6),
            ) || dist_rim < 2.8);
        let backcourt_stall_pen = if spacing.my_in_backcourt {
            0.52_f32
        } else {
            0.0
        };
        let severe_crowd_pen = if spacing.cur_min_mate < 2.25 {
            1.65_f32
        } else if spacing.cur_min_mate < 2.75 || spacing.cur_in_drive_lane {
            ((2.75 - spacing.cur_min_mate.min(2.75)) as f32 * 0.85 + 0.65).min(1.45)
        } else if spacing.need_separate {
            0.34
        } else {
            0.01
        } + backcourt_stall_pen;
        out.push(Affordance {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: my_xy,
            expected_value: (0.78
                + spacing.cur_spot_val.clamp(-0.60, 0.45)
                + if good_spot { 0.24 } else { 0.0 })
            .max(0.10),
            spacing_value: if good_spot { 0.26 } else { 0.06 },
            coach_alignment: coach.spacing_bias * 0.10,
            risk_cost: severe_crowd_pen,
            commit_ticks: 7,
            abort_mask: abort_flags::POSSESSION_CHANGED
                | abort_flags::BALL_OWNER_CHANGED
                | abort_flags::PASS_IN_FLIGHT
                | abort_flags::SHOT_RELEASED
                | abort_flags::HANDLER_DRIVING
                | abort_flags::SPACE_COMPROMISED,
        });
    }
}
