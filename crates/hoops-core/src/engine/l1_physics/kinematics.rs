//! L1 连续运动学规划、掩护导航与 10Hz CCD 刚体演员构建。
//! 严格禁止引用 L3/L4 决策路由与 `DecisionProvider`（由 `guard8` 门禁守卫）。

use crate::config_ir::AttrIdx;
#[cfg(any(test, feature = "baseline-probe"))]
use crate::engine::baseline_probe;
use crate::engine::l1_physics::physics;
use crate::engine::{
    defense, fiba_active_legal_guarding_position, is_legal_guarding_position,
    nearest_visible_defender, offense, OffBallScreen, SimulationEngine,
    MAX_CONCURRENT_OFFBALL_SCREENS,
};
use crate::execution_hooks;
use crate::physics::{CcdActor, MAX_CCD_ACTORS};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::{enums::*, state::*};

pub(in crate::engine) struct KinematicScreenContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_opt: Option<usize>,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) passer_pos: Option<usize>,
    pub(in crate::engine) handler_perim_ok: bool,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) pb_index: Option<usize>,
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
}

pub(in crate::engine) struct ResolvedScreens {
    pub(in crate::engine) active_ball_screen: Option<(usize, usize)>,
    pub(in crate::engine) offball_screens_buf: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    pub(in crate::engine) offball_screen_count: usize,
    pub(in crate::engine) nearby_screen: Option<(usize, usize)>,
}

pub(in crate::engine) struct KinematicPlanContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) full_press: bool,
    pub(in crate::engine) owner_slot_opt: Option<u8>,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) ball_xy: (f64, f64),
    pub(in crate::engine) ball_vel: (f64, f64),
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) pb_index: Option<usize>,
    pub(in crate::engine) paint_occupied: bool,
    pub(in crate::engine) observed_pnr_cov: Option<PnrCoverageKind>,
    pub(in crate::engine) active_ball_screen: Option<(usize, usize)>,
    pub(in crate::engine) offball_screens: &'a [OffBallScreen],
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) def_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) def_active: &'a [bool; 5],
    pub(in crate::engine) visible_handler_def_xy: (f64, f64),
    pub(in crate::engine) coordination: &'a defense::DefenseCoordination,
    pub(in crate::engine) strict_offball: [bool; 5],
    pub(in crate::engine) initial_active_cutter_count: usize,
}

pub(in crate::engine) struct KinematicPlans {
    pub(in crate::engine) plans: [Option<offense::OffensePlan>; 10],
    pub(in crate::engine) immediate_lane_exit: [bool; 10],
    pub(in crate::engine) must_exit_paint: [bool; 5],
    pub(in crate::engine) cut_triggers: [Option<(u8, u8, i8)>; 5],
}

pub(in crate::engine) struct CcdBuildContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) owner_slot_opt: Option<u8>,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) ball_xy: (f64, f64),
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) coordination: &'a defense::DefenseCoordination,
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) plans: &'a [Option<offense::OffensePlan>; 10],
    pub(in crate::engine) immediate_lane_exit: &'a [bool; 10],
    pub(in crate::engine) must_exit_paint: &'a [bool; 5],
    pub(in crate::engine) is_screen_or_dho: &'a [bool; 5],
}

pub(in crate::engine) struct CcdActorBatch {
    pub(in crate::engine) actors: [CcdActor; MAX_CCD_ACTORS],
    pub(in crate::engine) actor_count: usize,
    pub(in crate::engine) off_actor_idx: [usize; 5],
    pub(in crate::engine) off_caps: [f64; 5],
    pub(in crate::engine) off_holding_screen: [bool; 5],
    pub(in crate::engine) off_navigation: [physics::NavigationVelocity; 5],
}

impl SimulationEngine {
    pub(in crate::engine) fn resolve_kinematic_screens(
        &mut self,
        ctx: &KinematicScreenContext<'_>,
    ) -> ResolvedScreens {
        let &KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            passer_pos,
            handler_perim_ok,
            handler_xy,
            pb_index,
            off_xy,
            off_active,
        } = ctx;
        let pb_opt = pb_index.map(|i| &self.playbooks[i]);
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let mut active_ball_screen: Option<(usize, usize)> = None;
        let mut offball_screens_buf = [OffBallScreen {
            screener_pos: 0,
            cutter_pos: 0,
            screener_xy: (0.0, 0.0),
        }; MAX_CONCURRENT_OFFBALL_SCREENS];
        let mut offball_screen_count = 0usize;
        let mut eligible_on_ball = [None; 5];
        let mut eligible_off_ball = [None; 5];
        if let Some(phase) = phase_opt {
            if in_frontcourt {
                for (r_idx, act) in phase.actions.iter().enumerate() {
                    if act.0 != 2 {
                        continue;
                    }
                    let Some(scr_p) = self.state.slot_bindings[off_idx].slot_for_role(r_idx) else {
                        continue;
                    };
                    let raw_tgt_role = (act.3 as usize).min(4);
                    let targets_handler_role = pb_opt
                        .is_some_and(|pb| raw_tgt_role == (pb.role_priority[0] as usize).min(4))
                        || phase.actions[raw_tgt_role].0 == 1;
                    if !off_active[scr_p] || handler_pos_opt == Some(scr_p) {
                        continue;
                    }
                    let tgt_p_opt = self.state.slot_bindings[off_idx].slot_for_role(raw_tgt_role);
                    if targets_handler_role
                        || tgt_p_opt.is_some_and(|tgt_p| {
                            handler_pos_opt == Some(tgt_p) || passer_pos == Some(tgt_p)
                        })
                    {
                        if !handler_perim_ok
                            || !self.screen_has_live_handler(off_idx, handler_pos_idx)
                        {
                            continue;
                        }
                        eligible_on_ball[r_idx] = Some((scr_p as u8, handler_pos_idx as u8));
                        active_ball_screen.get_or_insert((scr_p, handler_pos_idx));
                    } else if let Some(tgt_p) = tgt_p_opt {
                        if tgt_p != scr_p
                            && self.screen_beneficiary_available(
                                self.state.team_states[off_idx].active_lineup_slots[tgt_p],
                            )
                        {
                            eligible_off_ball[r_idx] = Some((scr_p as u8, tgt_p as u8));
                            if let Some(sr_xy) = off_active[scr_p].then(|| off_xy[scr_p]) {
                                // Up to three off-ball screens may run at once, so a
                                // five-player set can present concurrent screens. A
                                // second screener for the same cutter stays legal;
                                // only an identical screener/cutter pair is dropped.
                                if offball_screen_count < MAX_CONCURRENT_OFFBALL_SCREENS
                                    && !offball_screens_buf[..offball_screen_count].iter().any(
                                        |screen| {
                                            screen.screener_pos == scr_p
                                                && screen.cutter_pos == tgt_p
                                        },
                                    )
                                {
                                    offball_screens_buf[offball_screen_count] = OffBallScreen {
                                        screener_pos: scr_p,
                                        cutter_pos: tgt_p,
                                        screener_xy: sr_xy,
                                    };
                                    offball_screen_count += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        if in_frontcourt && phase_opt.is_some() {
            let team = self.team_policy_observation(off_idx);
            let observation = execution_hooks::ScreenAssignmentObservation {
                team,
                eligible_on_ball,
                eligible_off_ball,
            };
            let legacy = execution_hooks::ScreenAssignments {
                on_ball: active_ball_screen.map(|(a, b)| (a as u8, b as u8)),
                off_ball: core::array::from_fn(|i| {
                    (i < offball_screen_count).then(|| {
                        let screen = offball_screens_buf[i];
                        (screen.screener_pos as u8, screen.cutter_pos as u8)
                    })
                }),
            };
            let policy = self
                .policies
                .at::<execution_hooks::AssignScreens>(team.side);
            let proposed = execution_hooks::decide_without_rng(
                policy,
                &observation,
                &[],
                &legacy,
                |default_plan| Some(*default_plan),
                |plan| {
                    let mut used = [false; 5];
                    if let Some(pair) = plan.on_ball {
                        if pair.0 == pair.1 || !eligible_on_ball.contains(&Some(pair)) {
                            return false;
                        }
                        used[usize::from(pair.0)] = true;
                    }
                    for pair in plan.off_ball.into_iter().flatten() {
                        if !eligible_off_ball.contains(&Some(pair)) || used[usize::from(pair.0)] {
                            return false;
                        }
                        used[usize::from(pair.0)] = true;
                    }
                    true
                },
            );
            let selected = self
                .accept_policy::<execution_hooks::AssignScreens>(off_idx, proposed)
                .unwrap_or(execution_hooks::ScreenAssignments {
                    on_ball: None,
                    off_ball: [None; 3],
                });
            active_ball_screen = selected
                .on_ball
                .map(|(a, b)| (usize::from(a), usize::from(b)));
            offball_screen_count = 0;
            for (a, b) in selected.off_ball.into_iter().flatten() {
                let screener_pos = usize::from(a);
                offball_screens_buf[offball_screen_count] = OffBallScreen {
                    screener_pos,
                    cutter_pos: usize::from(b),
                    screener_xy: off_xy[screener_pos],
                };
                offball_screen_count += 1;
            }
        }
        // Anticipation is not contact: preserve the defense's lookahead gate.
        let nearby_screen = active_ball_screen.filter(|&(screener, _)| {
            let (sx, sy) = off_xy[screener];
            libm::hypot(sx - handler_xy.0, sy - handler_xy.1) < 2.8
                || self.state.play_screen_contact_ds[off_idx] > 0
        });
        if active_ball_screen.is_none() {
            self.state.screen_ready_ticks[off_idx] = 0;
            self.state.play_screen_contact_ds[off_idx] = 0;
        }
        ResolvedScreens {
            active_ball_screen,
            offball_screens_buf,
            offball_screen_count,
            nearby_screen,
        }
    }

    pub(in crate::engine) fn compute_kinematic_plans(
        &mut self,
        ctx: KinematicPlanContext<'_>,
    ) -> KinematicPlans {
        let KinematicPlanContext {
            off_idx,
            def_idx,
            in_frontcourt,
            full_press,
            owner_slot_opt,
            handler_pos_idx,
            handler_xy,
            handler_is_driving,
            receiver_pos,
            ball_xy,
            ball_vel,
            attack_dir,
            rim_xy,
            pb_index,
            paint_occupied,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens: offball_screens_slice,
            off_xy,
            off_active,
            def_xy,
            def_active,
            visible_handler_def_xy,
            coordination,
            strict_offball,
            initial_active_cutter_count,
        } = ctx;
        let jump_lane_overrides = self.decide_jump_passing_lane_batch(
            def_idx,
            in_frontcourt,
            full_press,
            handler_pos_idx,
            handler_is_driving,
            rim_xy,
            coordination,
        );
        let pb_opt = pb_index.map(|i| &self.playbooks[i]);
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let visible_defenders = core::array::from_fn(|i| def_active[i].then_some(def_xy[i]));
        let nearest_defender =
            |target: (f64, f64)| nearest_visible_defender(&visible_defenders, target, attack_dir);
        let mut active_cutter_count = initial_active_cutter_count;
        let mut planned_off_xy = *off_xy;

        // Compute kinematic plans across both teams cleanly before mutating player state
        let mut plans: [Option<offense::OffensePlan>; 10] = [None; 10];
        let mut immediate_lane_exit = [false; 10];
        let mut must_exit_paint = [false; 5];
        let mut cut_triggers: [Option<(u8, u8, i8)>; 5] = [None; 5];
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r as usize).saturating_sub(offset);
                let Some(snap) = self.teams[team_idx].players.get(rank) else {
                    continue;
                };
                let is_handler = is_off && owner_slot_opt == Some(slot_idx as u8);
                let plan = if is_off {
                    let my_def_xy = nearest_defender(off_xy[p_pos]);
                    let legacy_target = || {
                        self.compute_offense_kinematic_target(offense::OffenseTargetContext {
                            off_idx,
                            p_pos,
                            roster_idx: r,
                            snap,
                            is_handler,
                            in_frontcourt,
                            handler_pos_idx,
                            handler_xy,
                            handler_def_xy: visible_handler_def_xy,
                            my_def_xy,
                            handler_is_driving,
                            pb_opt,
                            phase_opt,
                            paint_occupied,
                            active_cutter_count,
                            observed_pnr_cov,
                            active_ball_screen,
                            offball_screens: offball_screens_slice,
                            action_v2_opt: self.active_play_graph_action(off_idx, p_pos),
                            off_xy: &planned_off_xy,
                            off_active,
                            def_xy,
                            def_active,
                            attack_dir,
                            rim_xy,
                        })
                    };
                    let player = &self.state.players[usize::from(r)];
                    let engine_owned_target = receiver_pos == Some(p_pos)
                        || (is_handler
                            && (player.shot_windup_ticks > 0
                                || self.player_has_pending_shot(r)
                                || (player.action_state == PlayerActionState::Drive
                                    && player.action_timer_ds > 0)));
                    let (mut tx, mut ty, mut act_ov, mut spd_scale, new_cut, handoff_error) =
                        if engine_owned_target {
                            let target = legacy_target();
                            (
                                target.x_m,
                                target.y_m,
                                target.action,
                                target.tempo,
                                target.cut_trigger,
                                target.handoff_error,
                            )
                        } else if strict_offball[p_pos] {
                            (player.x_m, player.y_m, None, 0.0, None, None)
                        } else {
                            let observation = self.player_policy_observation(off_idx, r);
                            let bounds = self.geom.inbounds_nav_bounds(0.05);
                            let to_choice = |target: offense::OffenseKinematicTarget| {
                                execution_hooks::MovementChoice {
                                    target_m: [target.x_m, target.y_m],
                                    action: target.action,
                                    tempo: target.tempo,
                                    cut: target.cut_trigger,
                                }
                            };
                            // `legacy_target` must stay lazy so custom (non-legacy)
                            // OnBallMovement / OffBallTarget policies never trigger
                            // `compute_offense_kinematic_target` or `PlayHandoff`.
                            let mut handoff_error = None;
                            let validate =
                                |point_is_handler: bool, choice: &execution_hooks::MovementChoice| {
                                    let [x, y] = choice.target_m;
                                    x.is_finite()
                                        && y.is_finite()
                                        && bounds.clamp(x, y) == (x, y)
                                        && (0.0..=1.05).contains(&choice.tempo)
                                        && choice.action.is_none_or(|action| match action {
                                            PlayerActionState::Idle
                                            | PlayerActionState::Jog
                                            | PlayerActionState::Sprint
                                            | PlayerActionState::PostBackdown => true,
                                            PlayerActionState::SetScreen => {
                                                !point_is_handler
                                                    && (active_ball_screen
                                                        .is_some_and(|(slot, _)| slot == p_pos)
                                                        || offball_screens_slice.iter().any(
                                                            |screen| screen.screener_pos == p_pos,
                                                        ))
                                            }
                                            _ => false,
                                        })
                                        && choice.cut.is_none_or(|(kind, ticks, side)| {
                                            !point_is_handler
                                                && (1..=5).contains(&kind)
                                                && (1..=16).contains(&ticks)
                                                && matches!(side, -1 | 1)
                                                && player.offball_cut_timer_ds == 0
                                        })
                                };
                            let target = if is_handler {
                                let policy =
                                    self.policies.at_player::<execution_hooks::OnBallMovement>(
                                        observation,
                                        self.player_policy_slot(observation.roster),
                                    );
                                let result = execution_hooks::decide_without_rng(
                                    policy,
                                    &observation,
                                    &[],
                                    &(),
                                    |_| {
                                        let target = legacy_target();
                                        handoff_error = target.handoff_error;
                                        let mut choice = to_choice(target);
                                        let (cx, cy) =
                                            bounds.clamp(choice.target_m[0], choice.target_m[1]);
                                        choice.target_m = [cx, cy];
                                        choice.tempo = choice.tempo.clamp(0.0, 1.05);
                                        Some(choice)
                                    },
                                    |choice| validate(true, choice),
                                );
                                Self::accept_policy_at::<execution_hooks::OnBallMovement>(
                                    &mut self.first_policy_rejection,
                                    self.state.sim_tick,
                                    off_idx,
                                    result,
                                )
                            } else {
                                let policy =
                                    self.policies.at_player::<execution_hooks::OffBallTarget>(
                                        observation,
                                        self.player_policy_slot(observation.roster),
                                    );
                                let result = execution_hooks::decide_without_rng(
                                    policy,
                                    &observation,
                                    &[],
                                    &(),
                                    |_| {
                                        let target = legacy_target();
                                        handoff_error = target.handoff_error;
                                        let mut choice = to_choice(target);
                                        let (cx, cy) =
                                            bounds.clamp(choice.target_m[0], choice.target_m[1]);
                                        choice.target_m = [cx, cy];
                                        choice.tempo = choice.tempo.clamp(0.0, 1.05);
                                        Some(choice)
                                    },
                                    |choice| validate(false, choice),
                                );
                                Self::accept_policy_at::<execution_hooks::OffBallTarget>(
                                    &mut self.first_policy_rejection,
                                    self.state.sim_tick,
                                    off_idx,
                                    result,
                                )
                            };
                            target.map_or(
                                (player.x_m, player.y_m, None, 0.0, None, handoff_error),
                                |m| {
                                    (
                                        m.target_m[0],
                                        m.target_m[1],
                                        m.action,
                                        m.tempo,
                                        m.cut,
                                        handoff_error,
                                    )
                                },
                            )
                        };
                    if let Some(error) = handoff_error {
                        Self::accept_policy_at::<execution_hooks::PlayHandoff>(
                            &mut self.first_policy_rejection,
                            self.state.sim_tick,
                            off_idx,
                            Err(error),
                        );
                    }
                    if let Some((ck, _, _)) = new_cut {
                        if matches!(ck, 1 | 2 | 4 | 5) {
                            active_cutter_count += 1;
                        }
                    }
                    cut_triggers[p_pos] = new_cut;
                    if is_handler && in_frontcourt {
                        tx = if attack_dir > 0.0 {
                            tx.max(1.35)
                        } else {
                            tx.min(-1.35)
                        };
                    }
                    let receiving = receiver_pos == Some(p_pos);
                    let player_ref = &self.state.players[r as usize];
                    let handler_needs_exit = is_handler
                        && player_ref.paint_timer_ds >= 16
                        && !(player_ref.action_state == PlayerActionState::Drive
                            && player_ref.action_timer_ds > 0
                            && player_ref.vx_m_s * attack_dir > 0.0)
                        && player_ref.shot_windup_ticks == 0
                        && !self.player_has_pending_shot(r)
                        && player_ref.footwork.dribble_status != DribbleStatus::Gathered;
                    let offball_needs_exit =
                        !is_handler && !receiving && player_ref.paint_timer_ds >= 15;
                    if in_frontcourt && (offball_needs_exit || handler_needs_exit) {
                        let (ex, ey) = Self::nearest_paint_exit_target(
                            &self.geom,
                            player_ref.x_m,
                            player_ref.y_m,
                            attack_dir,
                            rim_xy.0,
                        );
                        tx = ex;
                        ty = ey;
                        act_ov = None;
                        spd_scale = spd_scale.max(0.88);
                        must_exit_paint[p_pos] = true;
                    }
                    planned_off_xy[p_pos] = (tx, ty);
                    (tx, ty, act_ov, spd_scale, false)
                } else {
                    let jump_lane_override = jump_lane_overrides[p_pos];
                    let debug_flags = std::cell::Cell::new(0);
                    let legacy_target = || {
                        let target =
                            self.compute_defense_kinematic_target(defense::DefenseTargetContext {
                                off_idx,
                                def_idx,
                                p_pos,
                                roster_idx: r,
                                in_frontcourt,
                                full_press,
                                handler_pos_idx,
                                handler_is_driving,
                                ball_xy,
                                ball_vel,
                                active_offball_screen: offball_screens_slice,
                                attack_dir,
                                rim_xy,
                                coordination,
                                jump_lane_override,
                            });
                        debug_flags.set(target.debug_flags);
                        (
                            (target.x_m, target.y_m, target.action, target.tempo),
                            target.on_ball_flag,
                        )
                    };
                    let legacy_sprint = std::cell::Cell::new(false);
                    let observation = self.player_policy_observation(def_idx, r);
                    let policy = self.policies.at_player::<execution_hooks::DefenseTarget>(
                        observation,
                        self.player_policy_slot(observation.roster),
                    );
                    let bounds = self.geom.inbounds_nav_bounds(0.55);
                    let proposal = execution_hooks::decide_without_rng(
                        policy,
                        &observation,
                        &[],
                        &(),
                        |_| {
                            let ((x, y, action, tempo), sprint) = legacy_target();
                            legacy_sprint.set(sprint);
                            let (cx, cy) = bounds.clamp(x, y);
                            Some(execution_hooks::MovementChoice {
                                target_m: [cx, cy],
                                action,
                                tempo: tempo.clamp(0.0, 1.05),
                                cut: None,
                            })
                        },
                        |movement| {
                            let [x, y] = movement.target_m;
                            x.is_finite()
                                && y.is_finite()
                                && bounds.clamp(x, y) == (x, y)
                                && (0.0..=1.05).contains(&movement.tempo)
                                && movement.cut.is_none()
                                && movement.action.is_none_or(|action| {
                                    matches!(
                                        action,
                                        PlayerActionState::Idle
                                            | PlayerActionState::Jog
                                            | PlayerActionState::Sprint
                                            | PlayerActionState::DefSlide
                                            | PlayerActionState::Closeout
                                            | PlayerActionState::NavScreen
                                    )
                                })
                        },
                    );
                    let movement = Self::accept_policy_at::<execution_hooks::DefenseTarget>(
                        &mut self.first_policy_rejection,
                        self.state.sim_tick,
                        def_idx,
                        proposal,
                    );
                    #[cfg(test)]
                    if let Some(target) = movement {
                        self.transient_target_xy[slot_idx] =
                            (target.target_m[0], target.target_m[1]);
                    }
                    self.transient_debug_flags[slot_idx] |= debug_flags.get();
                    let p = &self.state.players[usize::from(r)];
                    movement.map_or((p.x_m, p.y_m, None, 0.0, false), |m| {
                        (
                            m.target_m[0],
                            m.target_m[1],
                            m.action,
                            m.tempo,
                            legacy_sprint.get(),
                        )
                    })
                };
                if is_off {
                    plans[slot_idx] = Some(plan);
                } else {
                    // Consume L3 DefensiveDecision intent target into L1 defender kinematics
                    // BEFORE `paint_tap_out_override` so the 3-second lane tap-out safety
                    // constraint always has final authority over the blended target.
                    let mut blended_plan = plan;
                    let def_paint_caution = self.ruleset.clocks.defensive_3sec_enabled
                        && r != crate::ROSTER_IDX_NONE
                        && self.state.players[usize::from(r)].paint_timer_ds >= 10;
                    if in_frontcourt
                        && r != crate::ROSTER_IDX_NONE
                        && !def_paint_caution
                        && blended_plan.2 != Some(PlayerActionState::NavScreen)
                    {
                        if let Some([dx_i, dy_i]) = self.defense_intent_target_xy(def_idx, r) {
                            let w_l3 = if blended_plan.4 { 0.40 } else { 0.55 };
                            let w_l1 = 1.0 - w_l3;
                            blended_plan.0 =
                                (blended_plan.0 * w_l1 + dx_i * w_l3).clamp(-13.8, 13.8);
                            blended_plan.1 = (blended_plan.1 * w_l1 + dy_i * w_l3).clamp(-7.2, 7.2);
                        }
                    }
                    let (plan, exit) =
                        self.paint_tap_out_override(def_idx, r, in_frontcourt, blended_plan);
                    plans[slot_idx] = Some(plan);
                    immediate_lane_exit[slot_idx] = exit;
                }
            }
        }
        KinematicPlans {
            plans,
            immediate_lane_exit,
            must_exit_paint,
            cut_triggers,
        }
    }

    pub(in crate::engine) fn build_ccd_actors(
        &mut self,
        ctx: CcdBuildContext<'_>,
    ) -> CcdActorBatch {
        let CcdBuildContext {
            off_idx,
            def_idx,
            in_frontcourt,
            handler_is_driving,
            owner_slot_opt,
            receiver_pos,
            ball_xy,
            attack_dir,
            rim_xy,
            coordination,
            off_xy,
            off_active,
            plans,
            immediate_lane_exit,
            must_exit_paint,
            is_screen_or_dho,
        } = ctx;
        let actor_bounds = self.geom.playable_bounds(0.0);
        let mut actors = [CcdActor::placeholder(actor_bounds); MAX_CCD_ACTORS];
        let mut actor_count = 0usize;
        let mut off_actor_idx = [usize::MAX; 5];
        let mut off_caps = [0.0_f64; 5];
        let mut off_holding_screen = [false; 5];
        let mut off_navigation = [physics::NavigationVelocity::UNRESTRICTED; 5];
        let stop_bounds = self
            .geom
            .inbounds_nav_bounds(physics::NavigationVelocity::STOP_BUFFER_M);
        let locomotion = physics::LocomotionProfile::from_tunables(&self.tunables.physics);
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let Some((tx, ty, desired_action, speed_scale, is_on_ball_def_slot)) =
                    plans[slot_idx]
                else {
                    continue;
                };
                #[cfg(test)]
                if !is_off {
                    self.transient_target_xy[slot_idx] = (tx, ty);
                }
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                let rank = (r as usize).saturating_sub(offset);
                let snap = &self.teams[team_idx].players[rank];
                let is_handler = is_off && owner_slot_opt == Some(slot_idx as u8);
                // Precomputed before the mutable player borrow below.
                let strict_offball_actor = is_off
                    && !is_handler
                    && r != crate::ROSTER_IDX_NONE
                    && self.uses_strict_offball(off_idx, r);
                let mut eff_tx = tx;
                let mut eff_ty = ty;
                let mut eff_speed_scale = speed_scale;
                let mut lane_exit_override = immediate_lane_exit[slot_idx];
                // Final defensive 3-second lane tap-out safety barrier right before steering.
                if !is_off && in_frontcourt && r != crate::ROSTER_IDX_NONE {
                    let ((ox, oy, _, ospd, _), exit) = self.paint_tap_out_override(
                        def_idx,
                        r,
                        in_frontcourt,
                        (
                            eff_tx,
                            eff_ty,
                            desired_action,
                            eff_speed_scale,
                            is_on_ball_def_slot,
                        ),
                    );
                    eff_tx = ox;
                    eff_ty = oy;
                    eff_speed_scale = ospd;
                    lane_exit_override = lane_exit_override || exit;
                }
                let base_tx = eff_tx;
                let base_ty = eff_ty;
                {
                    let p = &mut self.state.players[r as usize];
                    if !is_off
                        && in_frontcourt
                        && !is_on_ball_def_slot
                        && coordination.is_man_to_man()
                    {
                        let is_xout = self.state.xout_rotator_slot[def_idx]
                            == CourtSlot::try_from_raw(slot_idx as u8)
                            && self.state.xout_timer_ds[def_idx] > 0;
                        let urgent_lane_exit = self.ruleset.clocks.defensive_3sec_enabled
                            && p.paint_timer_ds >= Self::DEF_3S_TAP_OUT_DS;
                        if is_xout
                            || lane_exit_override
                            || urgent_lane_exit
                            || desired_action == Some(PlayerActionState::NavScreen)
                            || !p.help_target_valid
                        {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_target_valid = true;
                            p.help_reaction_timer_ds = 0;
                        } else if libm::hypot(
                            base_tx - p.help_committed_xy[0],
                            base_ty - p.help_committed_xy[1],
                        ) > 0.75
                        {
                            if p.help_reaction_timer_ds == 0 {
                                let help_iq =
                                    f64::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
                                let [min_d, max_d] =
                                    self.tunables.physics.help_reaction_delay_min_max_ds;
                                let d_ticks = ((max_d as f64)
                                    - help_iq * ((max_d.saturating_sub(min_d)) as f64))
                                    .round()
                                    .clamp(1.0, 4.0)
                                    as u8;
                                p.help_reaction_timer_ds = d_ticks;
                            }
                            if p.help_reaction_timer_ds > 1 {
                                p.help_reaction_timer_ds -= 1;
                                eff_tx = p.help_committed_xy[0];
                                eff_ty = p.help_committed_xy[1];
                            } else {
                                p.help_reaction_timer_ds = 0;
                                p.help_committed_xy = [base_tx, base_ty];
                            }
                        } else {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_reaction_timer_ds = 0;
                        }
                    } else if !is_off {
                        p.help_committed_xy = [base_tx, base_ty];
                        p.help_target_valid = true;
                        p.help_reaction_timer_ds = 0;
                    }
                }

                if is_off
                    && !is_handler
                    && receiver_pos != Some(p_pos)
                    && desired_action != Some(PlayerActionState::SetScreen)
                {
                    let px = self.state.players[r as usize].x_m;
                    let py = self.state.players[r as usize].y_m;
                    let mut avoid_x = 0.0_f64;
                    let mut avoid_y = 0.0_f64;
                    let mut min_mate_d = 99.0_f64;
                    for k in 0..5 {
                        if k == p_pos || !off_active[k] {
                            continue;
                        }
                        let dx_m = px - off_xy[k].0;
                        let dy_m = py - off_xy[k].1;
                        let d_m = libm::hypot(dx_m, dy_m);
                        if d_m < min_mate_d {
                            min_mate_d = d_m;
                        }
                        let screen_pair = is_screen_or_dho[p_pos] && is_screen_or_dho[k];
                        let sep_r = if screen_pair {
                            offense::OFF_SCREEN_PAIR_MIN_SEP_M + 0.1
                        } else if owner_slot_opt == Some((off_idx * 5 + k) as u8) {
                            2.55
                        } else {
                            2.35
                        };
                        if d_m < sep_r {
                            let (ux, uy) = if d_m > 0.05 {
                                (dx_m / d_m, dy_m / d_m)
                            } else {
                                (0.0, if p_pos > k { 1.0 } else { -1.0 })
                            };
                            let w = (sep_r - d_m) / sep_r;
                            let push = 2.85 * w;
                            avoid_x += ux * push;
                            avoid_y += uy * push;
                        }
                    }
                    if libm::hypot(avoid_x, avoid_y) > 0.05 {
                        let raw_ax = eff_tx + avoid_x;
                        let raw_ay = eff_ty + avoid_y;
                        let (adj_x, adj_y) = if min_mate_d < 1.75 {
                            (
                                px + (raw_ax - px) * 0.45 + avoid_x * 0.85,
                                py + (raw_ay - py) * 0.45 + avoid_y * 0.85,
                            )
                        } else {
                            (raw_ax, raw_ay)
                        };
                        let (mut cx, cy) = self.geom.inbounds_nav_bounds(0.85).clamp(adj_x, adj_y);
                        if in_frontcourt {
                            cx = if attack_dir > 0.0 {
                                cx.max(1.35)
                            } else {
                                cx.min(-1.35)
                            };
                        }
                        if !must_exit_paint[p_pos]
                            || !self
                                .geom
                                .footprint_intersects_paint(cx, cy, attack_dir, 0.0, 0.40)
                        {
                            eff_tx = cx;
                            eff_ty = cy;
                        }
                        if min_mate_d < 1.85 {
                            eff_speed_scale = eff_speed_scale.max(0.68);
                        }
                    }
                }
                #[cfg(any(test, feature = "baseline-probe"))]
                if is_off {
                    let cur = self.state.players[r as usize];
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::POST_LOCAL_AVOIDANCE,
                        eff_tx,
                        eff_ty,
                        cur.vx_m_s,
                        cur.vy_m_s,
                    );
                }
                let reentry = if !is_handler && !(is_off && receiver_pos == Some(p_pos)) {
                    physics::NavigationVelocity::reentry_target(
                        &self.geom,
                        &self.state.players[r as usize],
                    )
                } else {
                    None
                };
                if let Some(target) = reentry {
                    (eff_tx, eff_ty) = target;
                }
                self.transient_target_xy[slot_idx] = (eff_tx, eff_ty);

                let last_pass_tick = self.state.ball.last_pass_completed_tick;
                let pass_age = self.state.sim_tick.saturating_sub(last_pass_tick);
                let has_last_passer = self.state.ball.last_passer_roster_idx.is_some();
                let is_shot_ground_prep = self.is_player_in_shot_ground_prep(r);
                let screen_face_target = if is_off
                    && desired_action == Some(PlayerActionState::SetScreen)
                {
                    // Prefer facing the defender nearest to the ball handler (chase defender)
                    // using only public court positions; fall back to screener position if no owner.
                    let sp = &self.state.players[r as usize];
                    let ref_xy = self
                        .state
                        .ball
                        .owner_slot
                        .and_then(|s| {
                            self.state.team_states[off_idx]
                                .active_lineup_slots
                                .get(usize::from(s) % 5)
                                .copied()
                        })
                        .filter(|&hr| hr != ROSTER_IDX_NONE)
                        .map_or((sp.x_m, sp.y_m), |hr| {
                            let hp = &self.state.players[usize::from(hr)];
                            (hp.x_m, hp.y_m)
                        });
                    let mut best_d = f64::INFINITY;
                    let mut best_xy: Option<(f64, f64)> = None;
                    for &dr in &self.state.team_states[def_idx].active_lineup_slots {
                        if dr == ROSTER_IDX_NONE {
                            continue;
                        }
                        let dp = &self.state.players[usize::from(dr)];
                        let d = libm::hypot(dp.x_m - ref_xy.0, dp.y_m - ref_xy.1);
                        if d < best_d {
                            best_d = d;
                            best_xy = Some((dp.x_m, dp.y_m));
                        }
                    }
                    best_xy
                } else {
                    None
                };
                let p = &mut self.state.players[r as usize];
                let p_action = p.action_state;
                let p_timer = p.action_timer_ds;
                if p.exiting_paint_grace_ticks > 0 {
                    p.exiting_paint_grace_ticks -= 1;
                }
                if p.contact_recovery_ticks > 0 {
                    p.contact_recovery_ticks -= 1;
                }
                let faking = p.pump_fake_ticks > 0;
                p.pump_fake_ticks = p.pump_fake_ticks.saturating_sub(1);
                let airborne = p.z_m > 0.0 || p.vz_m_s > 0.0;
                let is_grounded_shot_prep = is_handler && !airborne && is_shot_ground_prep;
                let dx = eff_tx - p.x_m;
                let dy = eff_ty - p.y_m;
                let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
                    + (f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0)
                        * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                            - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
                let is_gathered_handler =
                    is_handler && p.footwork.dribble_status == DribbleStatus::Gathered;
                // Keep residual catch motion separate from the decision to start a
                // dribble. Moving receivers still follow their adjustment trajectory;
                // only an already planted receiver preserves its stance for the read.
                let direct_catch = is_handler
                    && in_frontcourt
                    && !must_exit_paint[p_pos]
                    && reentry.is_none()
                    && p_action == PlayerActionState::Catch
                    && has_last_passer
                    && p.footwork.gather_tick == Some(last_pass_tick)
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
                let hold_plant =
                    direct_catch && pass_age <= 7 && u32::from(p_timer) + pass_age == 9;
                let suppress_residual_dribble = direct_catch && (pass_age <= 2 || hold_plant);
                if hold_plant || is_grounded_shot_prep {
                    self.transient_target_xy[slot_idx] = (p.x_m, p.y_m);
                }
                let use_skc_ground_prep = is_grounded_shot_prep && self.shot_kinematics.is_some();
                if let Some(skc) = self
                    .shot_kinematics
                    .as_ref()
                    .filter(|_| use_skc_ground_prep)
                {
                    let pos_xy = (p.x_m, p.y_m);
                    crate::physics::step_ground_prep_kinematics(
                        &mut p.vx_m_s,
                        &mut p.vy_m_s,
                        &mut p.facing_rad,
                        pos_xy,
                        rim_xy,
                        skc,
                        0.1,
                    );
                } else if !airborne
                    && (is_gathered_handler || hold_plant || faking || is_grounded_shot_prep)
                {
                    Self::brake_player(p, self.tunables.physics.shot_windup_params[4]);
                }
                let is_drive = is_handler && p_action == PlayerActionState::Drive && p_timer > 0;
                let cap_spd = if use_skc_ground_prep {
                    libm::hypot(p.vx_m_s, p.vy_m_s)
                } else if is_gathered_handler || is_grounded_shot_prep {
                    0.0
                } else if is_drive {
                    max_spd * 0.99
                } else if is_on_ball_def_slot {
                    let base_def_spd = if handler_is_driving {
                        max_spd * 0.87
                    } else {
                        max_spd * 0.96
                    };
                    base_def_spd * eff_speed_scale
                } else {
                    max_spd * eff_speed_scale
                };
                let acceleration = f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0;
                let max_acc = if is_on_ball_def_slot {
                    8.5 + acceleration * 3.0
                } else {
                    6.4 + acceleration * 3.0
                };
                let is_closeout = !is_off
                    && (p_action == PlayerActionState::Closeout
                        || desired_action == Some(PlayerActionState::Closeout));
                let cur_v = libm::hypot(p.vx_m_s, p.vy_m_s);
                let to_ball_x = ball_xy.0 - p.x_m;
                let to_ball_y = ball_xy.1 - p.y_m;
                let dist_to_ball = libm::hypot(to_ball_x, to_ball_y);
                let closing_ball_spd = if dist_to_ball > 1.0e-5 {
                    (p.vx_m_s * to_ball_x + p.vy_m_s * to_ball_y) / dist_to_ball
                } else {
                    0.0
                };
                let desired_norm = libm::hypot(dx, dy);
                let vel_target_cos = if cur_v > 1.0e-5 && desired_norm > 1.0e-5 {
                    (p.vx_m_s * dx + p.vy_m_s * dy) / (cur_v * desired_norm)
                } else {
                    1.0
                };
                let closeout_slide = !is_off
                    && ((is_closeout
                        && dist_to_ball <= 2.05
                        && cur_v > 3.3
                        && closing_ball_spd > 2.5)
                        || (is_on_ball_def_slot
                            && dist_to_ball <= 2.30
                            && cur_v > 3.2
                            && closing_ball_spd > 2.6
                            && vel_target_cos < 0.25));
                let mut profile = locomotion.for_player(snap);
                let fatigue = player_fatigue(p, &self.tunables);
                profile.lateral_cap *= 1.0 - 0.22 * fatigue;
                profile.lateral_acc *= 1.0 - 0.22 * fatigue;
                let mut player_nav_bounds = stop_bounds;
                if is_handler && in_frontcourt && !airborne && (p.x_m * attack_dir) >= 0.85 {
                    if attack_dir > 0.0 {
                        player_nav_bounds.min_x = player_nav_bounds.min_x.max(0.85);
                    } else {
                        player_nav_bounds.max_x = player_nav_bounds.max_x.min(-0.85);
                    }
                }
                let navigation = physics::NavigationVelocity::for_player(
                    p,
                    player_nav_bounds,
                    max_acc,
                    &profile,
                );
                let dist = if airborne
                    || is_gathered_handler
                    || hold_plant
                    || faking
                    || is_grounded_shot_prep
                {
                    libm::hypot(dx, dy)
                } else if closeout_slide {
                    Self::brake_player(p, max_acc * 0.78);
                    if p.contact_recovery_ticks == 0 {
                        p.contact_recovery_ticks = if cur_v > 4.4 { 4 } else { 3 };
                    }
                    libm::hypot(dx, dy)
                } else {
                    Self::steer_player_velocity(p, dx, dy, cap_spd, max_acc, &profile, navigation)
                };
                let cur_spd = libm::hypot(p.vx_m_s, p.vy_m_s);

                // A strict off-ball actor only turns toward the ball it can
                // actually see from where it stands; the authoritative position
                // stays an execution input, never a facing cue.
                let local_ball = !(strict_offball_actor
                    && !crate::perception::sight_line_clear(
                        [p.x_m, p.y_m],
                        p.facing_rad,
                        [ball_xy.0, ball_xy.1],
                    ));
                let facing_target = if desired_action == Some(PlayerActionState::SetScreen) {
                    if local_ball {
                        if let Some((dx_f, dy_f)) = screen_face_target {
                            libm::atan2(dy_f - p.y_m, dx_f - p.x_m)
                        } else {
                            libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                        }
                    } else {
                        p.facing_rad
                    }
                } else if is_handler {
                    if p_action == PlayerActionState::PostBackdown
                        || desired_action == Some(PlayerActionState::PostBackdown)
                    {
                        // 背身单打时背对篮筐
                        libm::atan2(p.y_m - rim_xy.1, p.x_m - rim_xy.0)
                    } else if cur_spd > 0.75 && !faking && !hold_plant && !is_grounded_shot_prep {
                        if !suppress_residual_dribble
                            && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat
                        {
                            p.footwork.dribble_status = DribbleStatus::Dribbling;
                        }
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m)
                    }
                } else if !is_off {
                    if cur_spd > max_spd * 0.7 {
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                    }
                } else if dist > 0.35 && cur_spd > 0.4 {
                    libm::atan2(p.vy_m_s, p.vx_m_s)
                } else if local_ball {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                } else {
                    p.facing_rad
                };
                if !airborne && !use_skc_ground_prep {
                    let turn_rate =
                        Self::turn_rate_for(&self.tunables.physics, snap, p.contact_recovery_ticks);
                    Self::turn_facing_toward(p, facing_target, turn_rate);
                }

                // Update defender Legal Guarding Position (LGP)
                if !is_off {
                    let bx_d = ball_xy.0 - p.x_m;
                    let by_d = ball_xy.1 - p.y_m;
                    let bd = libm::hypot(bx_d, by_d).max(1.0e-5);
                    let facing_cos = libm::cos(p.facing_rad) * (bx_d / bd)
                        + libm::sin(p.facing_rad) * (by_d / bd);
                    let grounded = p.z_m <= 0.02 && p.vz_m_s <= 0.0;
                    let vertical_contest_airborne = p.lgp_established_tick.is_some()
                        && p.action_state == PlayerActionState::ContestJump
                        && (p.z_m > 0.02 || p.vz_m_s > 0.05)
                        && cur_spd <= 0.75;
                    if is_legal_guarding_position(cur_spd, facing_cos, grounded) {
                        if p.lgp_established_tick.is_none() {
                            p.lgp_established_tick = Some(self.state.sim_tick);
                        }
                    } else if !fiba_active_legal_guarding_position(
                        p.lgp_established_tick.is_some(),
                        cur_spd,
                        facing_cos,
                        grounded,
                        vertical_contest_airborne,
                    ) {
                        p.lgp_established_tick = None;
                    }
                } else {
                    p.lgp_established_tick = None;
                }

                if !airborne
                    && !faking
                    && !is_grounded_shot_prep
                    && !(is_handler
                        && p_timer > 0
                        && matches!(
                            p_action,
                            PlayerActionState::Catch | PlayerActionState::Drive
                        ))
                {
                    p.action_state = if hold_plant {
                        PlayerActionState::Idle
                    } else if let Some(act_ov) = desired_action {
                        act_ov
                    } else if is_handler {
                        if cur_spd > 0.6 || p.footwork.dribble_status == DribbleStatus::Dribbling {
                            PlayerActionState::Dribble
                        } else {
                            PlayerActionState::Idle
                        }
                    } else if is_on_ball_def_slot && dist > 1.35 && cur_spd > 2.2 {
                        PlayerActionState::Closeout
                    } else if cur_spd > max_spd * 0.80 {
                        PlayerActionState::Sprint
                    } else if cur_spd > 0.55 {
                        if is_off {
                            PlayerActionState::Jog
                        } else {
                            PlayerActionState::DefSlide
                        }
                    } else {
                        PlayerActionState::Idle
                    };
                }

                let holding_screen = is_off && desired_action == Some(PlayerActionState::SetScreen);
                let rad = snap.physical.collision_radius_m();
                let is_grounded_ball_handler = self.state.ball.owner_slot == Some(slot_idx as u8)
                    && p.z_m <= 0.02
                    && p.vz_m_s <= 0.0
                    && !p.oob_reentry_pending
                    && !self.geom.is_out_of_bounds(p.x_m, p.y_m);
                let bounds = if is_grounded_ball_handler {
                    self.geom.inbounds_nav_bounds(rad)
                } else {
                    self.geom.playable_bounds(rad)
                };
                let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);
                if is_off {
                    if !airborne && reentry.is_none() {
                        off_actor_idx[p_pos] = actor_count;
                        off_caps[p_pos] = cap_spd;
                        off_navigation[p_pos] = navigation;
                    }
                    off_holding_screen[p_pos] = holding_screen;
                }
                actors[actor_count] = CcdActor {
                    slot: slot_idx,
                    canonical_actor_id: cid,
                    x: p.x_m,
                    y: p.y_m,
                    vx: p.vx_m_s,
                    vy: p.vy_m_s,
                    radius: rad,
                    inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                    bounds,
                };
                actor_count += 1;
            }
        }
        CcdActorBatch {
            actors,
            actor_count,
            off_actor_idx,
            off_caps,
            off_holding_screen,
            off_navigation,
        }
    }
}
