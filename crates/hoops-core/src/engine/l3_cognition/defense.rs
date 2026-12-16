// 防守模块：球队防守计划运行态、单拍防守协调与每名防守人的运动学目标。
// `TeamDefensePlan` 的字段只在本模块可见，进攻侧代码在类型层面无法读取对方私有防守计划；
// 对外只开放场上可观测的对位、只读审计快照与教练指令入口。

use crate::execution_hooks;
use crate::state::CourtSlot;
use crate::tactics::{
    assign_initial_defensive_matchups, compute_help_triangle, is_protected_defender,
    resolve_pnr_coverage, update_adaptive_coverage, HelpTriangleInput, PnrEvalContext,
};
use crate::{commands::*, config_ir::*, enums::*};

use crate::engine::SimulationEngine;

pub use crate::defense_plan::{DefensePlanInspection, TeamDefensePlan};

/// 本场全部可选防守计划：只按 id 查找，活跃计划的 id 封装在 `TeamDefensePlan` 内
#[derive(Debug, Clone)]
pub struct DefensePlaybooks(Vec<CompiledDefenseGameplan>);

impl DefensePlaybooks {
    pub fn new(plans: Vec<CompiledDefenseGameplan>) -> Self {
        Self(plans)
    }

    fn index_of(&self, gameplan_id: &GameplanId) -> Option<usize> {
        self.0
            .iter()
            .position(|plan| plan.gameplan_id == *gameplan_id)
    }

    pub(super) fn get(&self, gameplan_id: &GameplanId) -> Option<&CompiledDefenseGameplan> {
        self.index_of(gameplan_id).map(|i| &self.0[i])
    }
}

/// 单拍防守协调结果：字段只在防守模块内使用，对外只暴露场上可观测量
pub(in crate::engine) struct DefenseCoordination {
    #[cfg(test)]
    pub(crate) probe: DefenseResponsibilityProbe,
    plan_index: Option<usize>,
    zone_roles: [u8; 5],
    base_scheme: u8,
    active_pnr_cov: PnrCoverageKind,
    active_screener_pos: Option<usize>,
    active_screen_xy: Option<(f64, f64)>,
    low_man_def_pos: Option<usize>,
    second_help_def_pos: Option<usize>,
    double_team_def_pos: Option<usize>,
    per_opp_sag_target: Option<usize>,
    per_opp_sag_strength: f64,
    on_ball_def_xy: (f64, f64),
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DefenseResponsibilityProbe {
    pub low_man: Option<u8>,
    pub double_team: Option<u8>,
    pub zone_roles: [u8; 5],
    pub matchups: [u8; 5],
}

impl DefenseCoordination {
    /// 防守方是否按盯人落位（联防可由站位直接观测）
    pub(in crate::engine) fn is_man_to_man(&self) -> bool {
        self.base_scheme != 3
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(in crate::engine) struct InboundDefenseSetup {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) inb_xy: (f64, f64),
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) frontcourt_base: bool,
    pub(in crate::engine) inbounder_pos: usize,
}

pub(in crate::engine) struct DefenseTargetContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) p_pos: usize,
    pub(in crate::engine) roster_idx: u8,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) full_press: bool,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) ball_xy: (f64, f64),
    pub(in crate::engine) ball_vel: (f64, f64),
    pub(in crate::engine) active_offball_screen: &'a [crate::engine::OffBallScreen],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) coordination: &'a DefenseCoordination,
    pub(in crate::engine) jump_lane_override: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct DefenseKinematicTarget {
    pub(in crate::engine) x_m: f64,
    pub(in crate::engine) y_m: f64,
    pub(in crate::engine) action: Option<PlayerActionState>,
    pub(in crate::engine) tempo: f64,
    pub(in crate::engine) on_ball_flag: bool,
    pub(in crate::engine) debug_flags: u8,
}

impl DefenseKinematicTarget {
    pub(in crate::engine) const fn new(
        x_m: f64,
        y_m: f64,
        action: Option<PlayerActionState>,
        tempo: f64,
        on_ball_flag: bool,
        debug_flags: u8,
    ) -> Self {
        Self {
            x_m,
            y_m,
            action,
            tempo,
            on_ball_flag,
            debug_flags,
        }
    }
}

impl SimulationEngine {
    pub(in crate::engine) fn decide_switch_assignment(
        &mut self,
        def_idx: usize,
        team: execution_hooks::TeamDecision,
        cue: execution_hooks::SwitchCue,
        a: usize,
        b: usize,
        matchups: [u8; 5],
    ) -> bool {
        let side = Self::policy_side(def_idx);
        let has_custom = self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::DefensiveDecision);
        if self
            .decision_router
            .should_invoke(side, crate::decision::DecisionKind::DefensiveDecision)
        {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("sub_decision".to_string(), "switch_assignment".to_string());
            ctx.insert("switch_cue".to_string(), format!("{cue:?}"));
            ctx.insert("defender_slots".to_string(), format!("{a},{b}"));
            let legal = vec![
                crate::decision::LegalAction {
                    id: "switch".to_string(),
                    label: "Switch Matchups".to_string(),
                    description: "Swap defensive matchups between the two involved defenders"
                        .to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "stay_matchup".to_string(),
                    label: "Stay With Matchup".to_string(),
                    description: "Fight through the action and preserve original matchups"
                        .to_string(),
                    code_score: Some(0.35),
                },
            ];
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::DefensiveDecision,
                None,
                "Decide whether the defense should switch matchups on this screen/action.",
                legal,
                ctx,
                &mut rng,
            ) {
                if has_custom {
                    return chosen_id == "switch";
                }
            }
        }
        let observation = execution_hooks::SwitchObservation {
            team,
            cue,
            defender_slots: [a as u8, b as u8],
            matchups,
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::SwitchAssignment>(team.side),
            &observation,
            &[false, true],
            &(),
            |_| Some(true),
            |_| true,
        );
        let tick = self.state.sim_tick;
        Self::accept_policy_at::<execution_hooks::SwitchAssignment>(
            &mut self.first_policy_rejection,
            tick,
            def_idx,
            proposed,
        ) == Some(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn decide_jump_passing_lane_batch(
        &mut self,
        def_idx: usize,
        in_frontcourt: bool,
        full_press: bool,
        handler_pos_idx: usize,
        handler_is_driving: bool,
        rim_xy: (f64, f64),
        coordination: &DefenseCoordination,
    ) -> [Option<bool>; 5] {
        let mut overrides = [None; 5];
        if !(in_frontcourt || full_press)
            || handler_is_driving
            || self.state.xout_timer_ds[def_idx] > 0
        {
            return overrides;
        }
        let Some(pass) = self.state.ball.pass_ctx else {
            return overrides;
        };
        if pass.total_flight_ticks < 3
            || pass.pass_kind == crate::physics::pass::HANDOFF
            || pass.ticks_elapsed >= pass.total_flight_ticks
        {
            return overrides;
        }
        let side = Self::policy_side(def_idx);
        let duration_s = f64::from(pass.total_flight_ticks.max(1)) * 0.1;
        let cur_frac =
            (f64::from(pass.ticks_elapsed) / f64::from(pass.total_flight_ticks.max(1))).min(1.0);
        let rem_frac = (1.0 - cur_frac).max(0.0);

        // Pre-filter geometrically & tactically eligible defenders before building
        // any DecisionInput, keeping default path zero-alloc and avoiding wasted RTTs.
        let mut pending: Vec<(usize, u8, bool, crate::decision::DecisionInput)> = Vec::new();
        for p_pos in 0..5 {
            let r = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if r == ROSTER_IDX_NONE || coordination.low_man_def_pos == Some(p_pos) {
                continue;
            }
            let opp_pos = self.state.defense_plans[def_idx].matchups()[p_pos] as usize;
            if opp_pos == handler_pos_idx {
                continue;
            }
            if !self.decision_router.should_invoke_for_actor(
                side,
                Some(r),
                crate::decision::DecisionKind::DefensiveDecision,
            ) {
                continue;
            }
            let dp = &self.state.players[usize::from(r)];
            let (px, py) = (dp.x_m, dp.y_m);
            if libm::hypot(px - rim_xy.0, py - rim_xy.1) <= 3.8 {
                continue;
            }
            let d_rank = (r as usize).saturating_sub(def_idx * 15);
            let Some(def_snap) = self.teams[def_idx].players.get(d_rank) else {
                continue;
            };
            let max_spd = 4.6 + (f64::from(def_snap.attributes[AttrIdx::TopSpeed]) / 99.0) * 2.4;
            let max_hand_z = def_snap.physical.standing_reach_cm * 0.01 + dp.z_m + 0.25;
            let mut reachable = false;
            for ratio in [0.35_f64, 0.58, 0.78] {
                let cand_frac = (cur_frac + rem_frac * ratio).min(0.88);
                let pt = crate::physics::pass::position_at(
                    pass.pass_kind,
                    pass.start_pos_m,
                    pass.target_pos_m,
                    cand_frac,
                    duration_s,
                );
                if pt[2] < 0.65 || pt[2] > max_hand_z {
                    continue;
                }
                let dist = libm::hypot(pt[0] - px, pt[1] - py);
                let time_until = (cand_frac - cur_frac) * duration_s;
                if dist <= 2.15
                    && dist / max_spd <= time_until + 0.08
                    && crate::physics::pass::facing_cos((px, py), dp.facing_rad, pt) >= 0.20
                {
                    reachable = true;
                    break;
                }
            }
            if !reachable {
                continue;
            }
            let has_custom = self.decision_router.has_custom_provider_for_actor(
                side,
                Some(r),
                crate::decision::DecisionKind::DefensiveDecision,
            );
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("sub_decision".to_string(), "jump_passing_lane".to_string());
            ctx.insert("pass_kind".to_string(), pass.pass_kind.to_string());
            ctx.insert(
                "flight_ticks_remaining".to_string(),
                pass.total_flight_ticks
                    .saturating_sub(pass.ticks_elapsed)
                    .to_string(),
            );
            let observation = self.build_court_observation(def_idx, Some(r), ctx);
            let legal_actions = vec![
                crate::decision::LegalAction {
                    id: "jump_lane".to_string(),
                    label: "Jump Passing Lane".to_string(),
                    description: "Sprint toward the pass corridor to attempt an interception (risks losing position)".to_string(),
                    code_score: Some(0.65),
                },
                crate::decision::LegalAction {
                    id: "stay_home".to_string(),
                    label: "Stay Home".to_string(),
                    description: "Maintain defensive position and protect against blow-by or cut"
                        .to_string(),
                    code_score: Some(0.55),
                },
            ];
            pending.push((
                p_pos,
                r,
                has_custom,
                crate::decision::DecisionInput {
                    kind: crate::decision::DecisionKind::DefensiveDecision,
                    instruction: "A pass is in flight within reach. Decide whether to gamble and jump the passing lane or stay home.".to_string(),
                    observation,
                    legal_actions,
                },
            ));
        }

        if pending.is_empty() {
            return overrides;
        }

        // Group eligible defenders by their resolved provider pointer so per-actor
        // providers are strictly respected while sharing a single concurrent decide_batch RTT.
        let mut raw_results: Vec<
            Option<Result<crate::decision::DecisionOutput, crate::decision::DecisionProviderError>>,
        > = (0..pending.len()).map(|_| None).collect();
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
        for (idx, (_, r, _, _)) in pending.iter().enumerate() {
            let provider = self.decision_router.provider_for_actor(
                side,
                Some(*r),
                crate::decision::DecisionKind::DefensiveDecision,
            );
            let key = std::ptr::from_ref::<dyn crate::decision::DecisionProvider>(provider)
                as *const () as usize;
            if let Some((_, indices)) = groups.iter_mut().find(|(k, _)| *k == key) {
                indices.push(idx);
            } else {
                groups.push((key, vec![idx]));
            }
        }
        let mut rng = || 0.5;
        for (_, indices) in groups {
            let first_r = pending[indices[0]].1;
            let provider = self.decision_router.provider_for_actor(
                side,
                Some(first_r),
                crate::decision::DecisionKind::DefensiveDecision,
            );
            let batch_inputs: Vec<crate::decision::DecisionInput> =
                indices.iter().map(|&i| pending[i].3.clone()).collect();
            let batch_res = provider.decide_batch(&batch_inputs, &mut rng);
            for (idx, res) in indices.into_iter().zip(batch_res) {
                raw_results[idx] = Some(res);
            }
        }

        for ((p_pos, r, has_custom, inp), res_opt) in
            pending.into_iter().zip(raw_results)
        {
            let Some(res) = res_opt else {
                continue;
            };
            if let Ok(out) = res {
                if let Some(action) = inp.legal_actions.iter().find(|a| a.id == out.action_id) {
                    if self.decision_router.record_tape()
                        && self.decision_tape.len() < self.decision_router.max_tape_records()
                    {
                        self.decision_tape.push(crate::decision::DecisionRecord {
                            tick: self.state.sim_tick,
                            quarter: self.state.quarter,
                            game_clock_ds: self.state.game_clock_ds,
                            side,
                            kind: crate::decision::DecisionKind::DefensiveDecision,
                            actor_roster_idx: Some(r),
                            action_id: action.id.clone(),
                            action_label: action.label.clone(),
                            confidence: out.confidence,
                            probabilities: out.probabilities,
                            rationale: out.rationale,
                            cadence_ticks: self
                                .state
                                .players
                                .get(usize::from(r))
                                .map(|p| p.decision_clock.last_cadence_ticks),
                            source: out.source,
                        });
                    }
                    if has_custom {
                        overrides[p_pos] = Some(action.id == "jump_lane");
                    }
                }
            }
        }
        overrides
    }

    pub(in crate::engine) fn choose_contest(
        &mut self,
        def_idx: usize,
        roster: u8,
        cue: execution_hooks::ShotCue,
    ) -> bool {
        use execution_hooks::Reaction::{Jump, StayDown};
        let side = Self::policy_side(def_idx);
        let has_custom_def = self.decision_router.has_custom_provider_for_actor(
            side,
            Some(roster),
            crate::decision::DecisionKind::DefensiveDecision,
        );
        if self.decision_router.should_invoke_for_actor(
            side,
            Some(roster),
            crate::decision::DecisionKind::DefensiveDecision,
        ) {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("shot_cue".to_string(), format!("{cue:?}"));
            let legal = vec![
                crate::decision::LegalAction {
                    id: "jump_contest".to_string(),
                    label: "Jump Contest".to_string(),
                    description: "Jump to challenge the shot attempt".to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "stay_down".to_string(),
                    label: "Stay Down".to_string(),
                    description: "Stay grounded to avoid pump-fake fouls and box out".to_string(),
                    code_score: Some(0.3),
                },
            ];
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::DefensiveDecision,
                Some(roster),
                "Decide whether to jump to contest the shot or stay grounded.",
                legal,
                ctx,
                &mut rng,
            ) {
                if has_custom_def {
                    return chosen_id == "jump_contest";
                }
            }
        }
        let player = self.player_policy_observation(def_idx, roster);
        let proposed = execution_hooks::decide_without_rng(
            self.policies.at_player::<execution_hooks::Contest>(
                player,
                self.player_policy_slot(player.roster),
            ),
            &(player, cue),
            &[StayDown, Jump],
            &(),
            |_| Some(Jump),
            |_| true,
        );
        self.accept_policy::<execution_hooks::Contest>(def_idx, proposed) == Some(Jump)
    }

    fn assign_matchup_pair(matchups: &mut [u8; 5], defender: usize, attacker: usize) {
        if let Some(previous) = matchups
            .iter()
            .position(|&slot| usize::from(slot) == attacker)
        {
            matchups.swap(previous, defender);
        }
    }

    /// Position the defense for a dead-ball inbound from within the defense domain.
    /// The offense setup passes public court geometry and inbound location; only
    /// this module reads the defensive matchup state used to place defenders.
    #[allow(dead_code)]
    pub(in crate::engine) fn setup_defensive_inbound_formation(
        &mut self,
        setup: InboundDefenseSetup,
    ) {
        let InboundDefenseSetup {
            off_idx,
            def_idx,
            inb_xy,
            attack_dir,
            rim_xy,
            frontcourt_base,
            inbounder_pos,
        } = setup;
        let nav_bounds = self.geom.inbounds_nav_bounds(0.65);
        for p_pos in 0..5 {
            let defender_roster = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if defender_roster == ROSTER_IDX_NONE {
                continue;
            }
            let opponent_pos =
                (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
            let opponent_roster = self.state.team_states[off_idx].active_lineup_slots[opponent_pos];
            let (opponent_x, opponent_y) = if opponent_roster != ROSTER_IDX_NONE {
                let opponent = &self.state.players[usize::from(opponent_roster)];
                (opponent.x_m, opponent.y_m)
            } else {
                (rim_xy.0 - attack_dir * 3.0, 0.0)
            };
            let to_rim_x = rim_xy.0 - opponent_x;
            let to_rim_y = rim_xy.1 - opponent_y;
            let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.5);
            let gap = (if opponent_pos == inbounder_pos {
                2.4_f64
            } else {
                1.5_f64
            })
            .min(to_rim_len * 0.7);
            let raw_target_x = opponent_x + (to_rim_x / to_rim_len) * gap;
            let target_x = if frontcourt_base {
                raw_target_x
            } else {
                raw_target_x * 0.45 + (rim_xy.0 - attack_dir * 4.5) * 0.55
            };
            let (x, y) = nav_bounds.clamp(target_x, opponent_y + (to_rim_y / to_rim_len) * gap);
            let defender = &mut self.state.players[usize::from(defender_roster)];
            defender.x_m = x;
            defender.y_m = y;
            defender.vx_m_s = 0.0;
            defender.vy_m_s = 0.0;
            defender.facing_rad = libm::atan2(inb_xy.1 - y, inb_xy.0 - x);
            defender.action_state = PlayerActionState::Idle;
            defender.action_timer_ds = 0;
        }
    }

    pub(in crate::engine) fn assign_team_matchups_for_defense(&mut self, def_idx: usize) {
        let off_idx = 1 - def_idx;
        let defenders = self.state.team_states[def_idx].active_lineup_slots;
        let attackers = self.state.team_states[off_idx].active_lineup_slots;
        let lock = self.state.defense_plans[def_idx].manual_matchup_lock();
        let locked_def = defenders
            .iter()
            .position(|&r| r != ROSTER_IDX_NONE && r == lock[0]);
        let locked_off = attackers
            .iter()
            .position(|&r| r != ROSTER_IDX_NONE && r == lock[1]);
        let observation = execution_hooks::MatchupObservation {
            team: self.team_policy_observation(def_idx),
            opposing_lineup: attackers.map(|r| (r != ROSTER_IDX_NONE).then_some(r % 15)),
            locked_pair: locked_def.zip(locked_off).map(|(d, o)| (d as u8, o as u8)),
        };
        if lock[0] != ROSTER_IDX_NONE && observation.locked_pair.is_none() {
            self.state.defense_plans[def_idx].set_manual_matchup_lock([ROSTER_IDX_NONE; 2]);
        }
        let policy = self
            .policies
            .at::<execution_hooks::AssignMatchups>(observation.team.side);
        let previous = self.state.defense_plans[def_idx].matchups();
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            &[],
            &(),
            |_| Some(self.legacy_team_matchups(def_idx, lock)),
            |matchups| {
                let mut seen = [false; 5];
                for &slot in matchups {
                    let Some(assigned) = seen.get_mut(usize::from(slot)) else {
                        return false;
                    };
                    if *assigned {
                        return false;
                    }
                    *assigned = true;
                }
                observation
                    .locked_pair
                    .is_none_or(|(d, o)| matchups[usize::from(d)] == o)
            },
        );
        let mut next = self
            .accept_policy::<execution_hooks::AssignMatchups>(def_idx, proposed)
            .unwrap_or(previous);
        if let Some((d, o)) = observation.locked_pair {
            Self::assign_matchup_pair(&mut next, usize::from(d), usize::from(o));
        }
        self.state.defense_plans[def_idx].set_matchups(next);
    }

    fn legacy_team_matchups(&self, def_idx: usize, lock: [u8; 2]) -> [u8; 5] {
        let off_idx = 1 - def_idx;
        let gp_opt = self
            .defenses
            .index_of(&self.state.defense_plans[def_idx].gameplan_id())
            .map(|i| &self.defenses.0[i]);
        let mut off_snaps: [Option<&CompiledPlayerSnapshot>; 5] = [None; 5];
        let mut def_snaps: [Option<&CompiledPlayerSnapshot>; 5] = [None; 5];
        for i in 0..5 {
            let or = self.state.team_states[off_idx].active_lineup_slots[i];
            if or != ROSTER_IDX_NONE {
                off_snaps[i] = self.teams[off_idx]
                    .players
                    .get((or as usize).saturating_sub(off_idx * 15));
            }
            let dr = self.state.team_states[def_idx].active_lineup_slots[i];
            if dr != ROSTER_IDX_NONE {
                def_snaps[i] = self.teams[def_idx]
                    .players
                    .get((dr as usize).saturating_sub(def_idx * 15));
            }
        }
        let mut matchups = assign_initial_defensive_matchups(gp_opt, &off_snaps, &def_snaps);
        let defenders = self.state.team_states[def_idx].active_lineup_slots;
        let attackers = self.state.team_states[off_idx].active_lineup_slots;
        for &(defender_rank, attacker_rank) in &self.teams[def_idx].tactics.matchup_overrides {
            let d = defenders
                .iter()
                .position(|&r| r < 30 && r % 15 == defender_rank);
            let o = attackers
                .iter()
                .position(|&r| r < 30 && r % 15 == attacker_rank);
            if let (Some(d), Some(o)) = (d, o) {
                Self::assign_matchup_pair(&mut matchups, d, o);
            }
        }
        // 教练手动对位锁优先于球队静态配置，直至防守人或被防守人下场或教练 Clear
        let [locked_defender, locked_attacker] = lock;
        if locked_defender != ROSTER_IDX_NONE {
            let d = defenders.iter().position(|&r| r == locked_defender);
            let o = attackers.iter().position(|&r| r == locked_attacker);
            if let (Some(d), Some(o)) = (d, o) {
                Self::assign_matchup_pair(&mut matchups, d, o);
            }
        }
        // Opponent adjustments (§9 P5) are applied here, at matchup-assignment
        // time, so the adjustment is stable for the whole possession instead of
        // being re-evaluated (and undone) every tick. They react only to the
        // *observed* opponent lineup; the opponent's private plan is never read.
        let locked_def_pos = (locked_defender != ROSTER_IDX_NONE)
            .then(|| {
                self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .position(|&r| r == locked_defender)
            })
            .flatten();
        let locked_off_pos = (locked_attacker != ROSTER_IDX_NONE)
            .then(|| {
                self.state.team_states[off_idx]
                    .active_lineup_slots
                    .iter()
                    .position(|&r| r == locked_attacker)
            })
            .flatten();
        if let Some(adjustment) = self.opponent_adjustment_of_kind(
            def_idx,
            self.teams[off_idx].team_id.as_str(),
            OpponentAdjustmentV2::MismatchHunt,
        ) {
            if let Some(adjusted) = self.compute_opponent_adjustment_matchups(
                def_idx,
                off_idx,
                usize::MAX,
                adjustment,
                locked_def_pos,
                locked_off_pos,
                matchups,
            ) {
                matchups = adjusted;
            }
        }
        matchups
    }

    fn reset_def_matchups(&mut self, def_idx: usize) {
        let plan = &self.state.defense_plans[def_idx];
        let should_reset = self
            .defenses
            .index_of(&plan.gameplan_id())
            .map(|i| &self.defenses.0[i])
            .is_some_and(|gp| {
                gp.base_scheme == 1
                    || gp.hide_on_weakest_shooter
                    || plan.adaptive_coverage().active_coverage == PnrCoverageKind::Switch
                    || gp
                        .pnr_rules
                        .iter()
                        .any(|r| r.coverage == PnrCoverageKind::Switch)
            });
        if should_reset {
            self.assign_team_matchups_for_defense(def_idx);
        }
    }

    pub(in crate::engine) fn record_defense_possession_outcome(
        &mut self,
        def_idx: usize,
        off_idx: usize,
        points_allowed: u8,
    ) {
        let off_has_three_threat = (0..5).any(|p_pos| {
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r == ROSTER_IDX_NONE {
                return false;
            }
            let rank = (r as usize).saturating_sub(off_idx * 15);
            self.teams[off_idx]
                .players
                .get(rank)
                .is_some_and(|pl| pl.attributes[AttrIdx::ThreePoint] >= 78)
        });
        let gameplan_id = self.state.defense_plans[def_idx].gameplan_id();
        let side = Self::policy_side(def_idx);
        let has_custom_scheme = self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::DefenseScheme);
        if self
            .decision_router
            .should_invoke(side, crate::decision::DecisionKind::DefenseScheme)
        {
            let current = self.state.defense_plans[def_idx].adaptive_coverage();
            let mut dctx = std::collections::BTreeMap::new();
            dctx.insert(
                "current_coverage".to_string(),
                format!("{:?}", current.active_coverage),
            );
            dctx.insert("points_allowed".to_string(), points_allowed.to_string());
            dctx.insert(
                "opposing_three_point_threat".to_string(),
                off_has_three_threat.to_string(),
            );
            let cov_options = [
                (
                    PnrCoverageKind::Drop,
                    "drop",
                    "Drop",
                    "Drop big toward the paint to protect the rim",
                ),
                (
                    PnrCoverageKind::Switch,
                    "switch",
                    "Switch",
                    "Switch all ball screens to neutralize pull-ups",
                ),
                (
                    PnrCoverageKind::Blitz,
                    "blitz",
                    "Blitz",
                    "Trap the ball handler aggressively off the screen",
                ),
                (
                    PnrCoverageKind::HighShowAndRecover,
                    "hedge",
                    "Hedge",
                    "Hard show and recover on the ball handler",
                ),
                (
                    PnrCoverageKind::Ice,
                    "ice",
                    "Ice",
                    "Force the ball handler away from the screen toward the sideline",
                ),
            ];
            let legal: Vec<crate::decision::LegalAction> = cov_options
                .iter()
                .map(|&(cov, id, label, desc)| crate::decision::LegalAction {
                    id: id.to_string(),
                    label: label.to_string(),
                    description: desc.to_string(),
                    code_score: Some(if cov == current.active_coverage {
                        0.8
                    } else {
                        0.5
                    }),
                })
                .collect();
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::DefenseScheme,
                None,
                "Select the defensive pick-and-roll coverage scheme.",
                legal,
                dctx,
                &mut rng,
            ) {
                if has_custom_scheme {
                    if let Some(&(cov, _, _, _)) =
                        cov_options.iter().find(|&&(_, id, _, _)| id == chosen_id)
                    {
                        let mut next_cov = current;
                        next_cov.active_coverage = cov;
                        self.state.defense_plans[def_idx].set_adaptive_coverage(next_cov);
                        return;
                    }
                }
            }
        }
        if let Some(gp) = self
            .defenses
            .index_of(&gameplan_id)
            .map(|i| &self.defenses.0[i])
        {
            let current = self.state.defense_plans[def_idx].adaptive_coverage();
            let observation = execution_hooks::CoverageObservation {
                team: self.team_policy_observation(def_idx),
                current,
                points_allowed,
                opposing_three_point_threat: off_has_three_threat,
            };
            let policy = self
                .policies
                .at::<execution_hooks::AdaptCoverage>(observation.team.side);
            let mut next = current;
            next.n_possessions = next.n_possessions.saturating_add(1);
            next.observed_points = next
                .observed_points
                .saturating_add(u32::from(points_allowed));
            if current.cooldown_remaining > 0 {
                next.cooldown_remaining -= 1;
            } else {
                let mut candidates_buf = [current.active_coverage; 16];
                let mut candidates_len = 1usize;
                for trigger in &gp.adaptation_triggers {
                    let alternate = if !current.escalated
                        && current.active_coverage == trigger.watch_coverage
                    {
                        Some(trigger.escalate_to_coverage)
                    } else if current.escalated
                        && current.active_coverage == trigger.escalate_to_coverage
                    {
                        Some(trigger.watch_coverage)
                    } else {
                        None
                    };
                    if let Some(value) =
                        alternate.filter(|value| !candidates_buf[..candidates_len].contains(value))
                    {
                        if candidates_len < candidates_buf.len() {
                            candidates_buf[candidates_len] = value;
                            candidates_len += 1;
                        }
                    }
                }
                let candidates = &candidates_buf[..candidates_len];
                let proposed = execution_hooks::decide_without_rng(
                    policy,
                    &observation,
                    candidates,
                    &(&observation, gp),
                    |&(obs, gp)| {
                        let mut probe = obs.current;
                        update_adaptive_coverage(
                            &mut probe,
                            gp,
                            obs.points_allowed,
                            obs.opposing_three_point_threat,
                        );
                        Some(probe.active_coverage)
                    },
                    |value| candidates.contains(value),
                );
                if let Some(choice) = self
                    .accept_policy::<execution_hooks::AdaptCoverage>(def_idx, proposed)
                    .filter(|&value| value != current.active_coverage)
                {
                    let gp = &self.defenses.0[self
                        .defenses
                        .index_of(&gameplan_id)
                        .expect("gameplan was found")];
                    if let Some(trigger) = gp.adaptation_triggers.iter().find(|trigger| {
                        if current.escalated {
                            current.active_coverage == trigger.escalate_to_coverage
                                && choice == trigger.watch_coverage
                        } else {
                            current.active_coverage == trigger.watch_coverage
                                && choice == trigger.escalate_to_coverage
                        }
                    }) {
                        next.active_coverage = choice;
                        next.escalated = !current.escalated;
                        next.n_possessions = 0;
                        next.observed_points = 0;
                        next.cooldown_remaining = trigger.cooldown_possessions;
                    }
                }
            }
            self.state.defense_plans[def_idx].set_adaptive_coverage(next);
        }
        self.reset_def_matchups(def_idx);
    }

    /// 执行 `SetDefensiveGameplan` 教练指令的四个补丁字段
    pub(in crate::engine) fn apply_defensive_gameplan_patch(
        &mut self,
        team_idx: usize,
        gameplan_id: PatchField<GameplanId>,
        protect_targets: PatchField<InlinePlayerList<5>>,
        pnr_rule_override: PatchField<PnrRuleId>,
        matchup_override: PatchField<(u8, u8)>,
    ) {
        let plan = &mut self.state.defense_plans[team_idx];
        if let PatchField::Set(id) = gameplan_id {
            plan.set_gameplan_id(id);
        }
        match protect_targets {
            PatchField::Clear => plan.set_protect_targets(InlinePlayerList::default()),
            PatchField::Set(l) => plan.set_protect_targets(l),
            PatchField::Keep => {}
        }
        match pnr_rule_override {
            PatchField::Clear => plan.set_pnr_rule_override(None),
            PatchField::Set(id) => plan.set_pnr_rule_override(Some(id)),
            PatchField::Keep => {}
        }
        match matchup_override {
            PatchField::Set((defender, attacker)) => {
                let defenders = self.state.team_states[team_idx].active_lineup_slots;
                let attackers = self.state.team_states[1 - team_idx].active_lineup_slots;
                let d = defenders
                    .iter()
                    .position(|&r| r == defender && r != ROSTER_IDX_NONE);
                let o = attackers
                    .iter()
                    .position(|&r| r == attacker && r != ROSTER_IDX_NONE);
                if let (Some(d), Some(o)) = (d, o) {
                    Self::assign_matchup_pair(plan.matchups_mut(), d, o);
                    plan.set_manual_matchup_lock([defender, attacker]);
                }
            }
            PatchField::Clear => {
                plan.set_manual_matchup_lock([ROSTER_IDX_NONE; 2]);
                self.assign_team_matchups_for_defense(team_idx);
            }
            PatchField::Keep => {}
        }
    }

    /// 审计用：当前生效的 PnR 掩护防守覆盖
    pub(in crate::engine) fn audit_defensive_coverage(&self, defense: usize) -> PnrCoverageKind {
        let plan = &self.state.defense_plans[defense];
        let adaptive = plan.adaptive_coverage();
        if adaptive.escalated {
            return adaptive.active_coverage;
        }
        let gameplan = self
            .defenses
            .index_of(&plan.gameplan_id())
            .map(|i| &self.defenses.0[i]);
        if let (Some(gameplan), Some(rule_id)) = (gameplan, plan.pnr_rule_override()) {
            if let Some(rule) = gameplan
                .pnr_rules
                .iter()
                .find(|rule| rule.rule_id == rule_id)
            {
                return rule.coverage;
            }
        }
        match gameplan.map(|gameplan| gameplan.base_scheme) {
            Some(1) => PnrCoverageKind::Switch,
            Some(2) => PnrCoverageKind::Blitz,
            _ => PnrCoverageKind::Drop,
        }
    }

    /// The opponent adjustment configured for this defense against the given
    /// opponent team id, if any.
    pub fn opponent_adjustment(
        &self,
        def_idx: usize,
        opponent_team_id: &str,
    ) -> Option<CompiledOpponentAdjustmentV2> {
        self.defense_strategy.as_ref()?.teams[def_idx]
            .as_ref()?
            .opponent_adjustments
            .iter()
            .find(|adjustment| adjustment.opponent_team_id.as_str() == opponent_team_id)
            .copied()
    }

    /// Find the adjustment of a particular kind for the observed opponent.
    /// A team may configure several independent responses to one opponent.
    pub fn opponent_adjustment_of_kind(
        &self,
        def_idx: usize,
        opponent_team_id: &str,
        kind: OpponentAdjustmentV2,
    ) -> Option<CompiledOpponentAdjustmentV2> {
        self.defense_strategy.as_ref()?.teams[def_idx]
            .as_ref()?
            .opponent_adjustments
            .iter()
            .find(|adjustment| {
                adjustment.opponent_team_id.as_str() == opponent_team_id
                    && adjustment.adjustment == kind
            })
            .copied()
    }

    /// Resolve the configured HackTarget to an active offensive lineup slot.
    /// When no slot is explicitly configured, target the observed lineup's
    /// strongest primary creator; no opponent private tactics are inspected.
    pub fn hack_target_slot(&self, def_idx: usize, opponent_team_id: &str) -> Option<usize> {
        let adjustment = self.opponent_adjustment_of_kind(
            def_idx,
            opponent_team_id,
            OpponentAdjustmentV2::HackTarget,
        )?;
        if adjustment.strength <= 0.0 {
            return None;
        }
        let off_idx = 1 - def_idx;
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        adjustment
            .target
            .map(usize::from)
            .filter(|&slot| slot < 5 && lineup[slot] != ROSTER_IDX_NONE)
            .or_else(|| {
                (0..5)
                    .filter(|&slot| lineup[slot] != ROSTER_IDX_NONE)
                    .max_by(|&a, &b| {
                        let ra = usize::from(lineup[a]) % 15;
                        let rb = usize::from(lineup[b]) % 15;
                        self.teams[off_idx].players[ra].functional.scores[0]
                            .total_cmp(&self.teams[off_idx].players[rb].functional.scores[0])
                    })
            })
    }

    /// The lineup constraints configured for this defense, if any.
    pub fn team_defense_strategy(&self, team_idx: usize) -> Option<&CompiledTeamDefenseStrategyV2> {
        self.defense_strategy
            .as_ref()?
            .teams
            .get(team_idx)?
            .as_ref()
    }

    pub fn lineup_constraints(&self, def_idx: usize) -> Option<CompiledLineupConstraintsV2> {
        self.team_defense_strategy(def_idx)
            .map(|strategy| strategy.lineup_constraints)
    }

    pub fn sideline_trap_enabled(&self, def_idx: usize) -> bool {
        self.team_defense_strategy(def_idx)
            .is_some_and(|strategy| strategy.sideline_trap_enabled)
    }

    /// The domino rotation map configured for this defense.
    pub fn domino_rotation(&self, def_idx: usize) -> Option<[u8; 5]> {
        self.defense_strategy.as_ref()?.teams[def_idx]
            .as_ref()?
            .domino_rotation
            .into()
    }

    /// Apply a configured opponent adjustment to the live matchups.
    ///
    /// * `MismatchHunt` sends the defense's best point-of-attack defender at the
    ///   opponent's weakest perimeter matchup.
    /// * `PerOppSag` puts the defense's weakest perimeter defender on the
    ///   opponent's weakest shooter so the defense sags off.
    /// * `DoubleOnCatch` is handled by the help triangle and is recorded as an
    ///   active adjustment for the closeout path.
    /// * `HackTarget` marks the opponent's primary scorer as the foul target.
    ///
    /// Only public information (ratings, positions) is used.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_opponent_adjustment_matchups(
        &self,
        def_idx: usize,
        off_idx: usize,
        handler_pos_idx: usize,
        adjustment: CompiledOpponentAdjustmentV2,
        locked_def_pos: Option<usize>,
        locked_off_pos: Option<usize>,
        matchups: [u8; 5],
    ) -> Option<[u8; 5]> {
        let swap_allowed = |matchups: [u8; 5], a: usize, b: usize| {
            locked_def_pos != Some(a)
                && locked_def_pos != Some(b)
                && locked_off_pos != Some(usize::from(matchups[a]))
                && locked_off_pos != Some(usize::from(matchups[b]))
        };
        let off_lineup = self.state.team_states[off_idx].active_lineup_slots;
        let def_lineup = self.state.team_states[def_idx].active_lineup_slots;
        let strength = adjustment.strength.clamp(0.0, 1.0);
        match adjustment.adjustment {
            OpponentAdjustmentV2::MismatchHunt => {
                // The opponent's weakest perimeter shooter by three-point rating.
                let weakest = (0..5)
                    .filter(|&pos| off_lineup[pos] != ROSTER_IDX_NONE)
                    .min_by(|&a, &b| {
                        let ra = self.teams[off_idx].players[(off_lineup[a] as usize) % 15]
                            .attributes[AttrIdx::ThreePoint]
                            as i32;
                        let rb = self.teams[off_idx].players[(off_lineup[b] as usize) % 15]
                            .attributes[AttrIdx::ThreePoint]
                            as i32;
                        ra.cmp(&rb)
                    })?;
                // The defense's best point-of-attack defender.
                let best = (0..5)
                    .filter(|&pos| def_lineup[pos] != ROSTER_IDX_NONE)
                    .max_by(|&a, &b| {
                        let sa = self.teams[def_idx].players[(def_lineup[a] as usize) % 15]
                            .functional
                            .scores[6];
                        let sb = self.teams[def_idx].players[(def_lineup[b] as usize) % 15]
                            .functional
                            .scores[6];
                        sa.total_cmp(&sb)
                    })?;
                if weakest == handler_pos_idx {
                    return None;
                }
                let current_guard = (0..5)
                    .find(|&dp| matchups[dp] as usize == weakest)
                    .unwrap_or(best);
                if current_guard == best
                    || !swap_allowed(matchups, best, current_guard)
                    || strength <= 0.0
                {
                    return None;
                }
                let mut new_matchups = matchups;
                new_matchups.swap(best, current_guard);
                Some(new_matchups)
            }
            OpponentAdjustmentV2::PerOppSag => {
                // The defense's weakest perimeter defender sags off onto the
                // opponent's weakest shooter.
                let weakest = (0..5)
                    .filter(|&pos| off_lineup[pos] != ROSTER_IDX_NONE)
                    .min_by(|&a, &b| {
                        let ra = self.teams[off_idx].players[(off_lineup[a] as usize) % 15]
                            .attributes[AttrIdx::ThreePoint]
                            as i32;
                        let rb = self.teams[off_idx].players[(off_lineup[b] as usize) % 15]
                            .attributes[AttrIdx::ThreePoint]
                            as i32;
                        ra.cmp(&rb)
                    })?;
                if weakest == handler_pos_idx {
                    return None;
                }
                let weakest_guard = (0..5)
                    .filter(|&pos| def_lineup[pos] != ROSTER_IDX_NONE)
                    .min_by(|&a, &b| {
                        let sa = self.teams[def_idx].players[(def_lineup[a] as usize) % 15]
                            .attributes[AttrIdx::PerimeterDefense]
                            as i32;
                        let sb = self.teams[def_idx].players[(def_lineup[b] as usize) % 15]
                            .attributes[AttrIdx::PerimeterDefense]
                            as i32;
                        sa.cmp(&sb)
                    })?;
                let current_guard = (0..5)
                    .find(|&dp| matchups[dp] as usize == weakest)
                    .unwrap_or(weakest_guard);
                if current_guard == weakest_guard
                    || !swap_allowed(matchups, weakest_guard, current_guard)
                    || strength <= 0.0
                {
                    return None;
                }
                let mut new_matchups = matchups;
                new_matchups.swap(weakest_guard, current_guard);
                Some(new_matchups)
            }
            OpponentAdjustmentV2::DoubleOnCatch => {
                // A double is a transient second-defender assignment, never a
                // permanent matchup swap (which would strand the original guard).
                None
            }
            OpponentAdjustmentV2::HackTarget => {
                // The foul target is the opponent's primary scorer; the defense
                // keeps its strongest defender on that attacker.
                let target = adjustment
                    .target
                    .map(usize::from)
                    .filter(|&target| target < 5 && off_lineup[target] != ROSTER_IDX_NONE)?;
                let best = (0..5)
                    .filter(|&pos| def_lineup[pos] != ROSTER_IDX_NONE)
                    .max_by(|&a, &b| {
                        let sa = self.teams[def_idx].players[(def_lineup[a] as usize) % 15]
                            .functional
                            .scores[6];
                        let sb = self.teams[def_idx].players[(def_lineup[b] as usize) % 15]
                            .functional
                            .scores[6];
                        sa.total_cmp(&sb)
                    })?;
                let current_guard = (0..5)
                    .find(|&dp| matchups[dp] as usize == target)
                    .unwrap_or(best);
                if current_guard == best
                    || !swap_allowed(matchups, best, current_guard)
                    || strength <= 0.0
                {
                    return None;
                }
                let mut new_matchups = matchups;
                new_matchups.swap(best, current_guard);
                Some(new_matchups)
            }
        }
    }

    /// Apply the domino rotation after the ball changes hands.
    ///
    /// `domino_rotation[slot]` names the slot whose defender hands the
    /// assignment over to `slot`. The rotation is applied to the cycle of the
    /// permutation that contains the defender on the new ball handler: every
    /// defender in that cycle takes over the assignment of the next one, so the
    /// weak side slides toward the ball while the matchup map stays a
    /// permutation of the attackers.
    ///
    /// A coach's manual matchup lock outranks the automatic rotation, so the
    /// rotation is skipped while a lock is active. Returns the number of
    /// defenders whose assignment actually changed.
    pub fn apply_domino_rotation(&mut self, def_idx: usize, new_handler_pos: usize) -> u8 {
        let Some(rotation) = self.domino_rotation(def_idx) else {
            return 0;
        };
        if rotation == [0, 1, 2, 3, 4] {
            // The identity map means no rotation is configured.
            return 0;
        }
        // A coach's manual matchup lock is a coach instruction and outranks the
        // automatic rotation.
        let [locked_defender, locked_attacker] =
            self.state.defense_plans[def_idx].manual_matchup_lock();
        if locked_defender != ROSTER_IDX_NONE || locked_attacker != ROSTER_IDX_NONE {
            return 0;
        }
        let matchups = self.state.defense_plans[def_idx].matchups();
        let Some(anchor) = (0..5).find(|&dp| matchups[dp] as usize == new_handler_pos) else {
            return 0;
        };
        // The cycle of the rotation permutation that contains the anchor.
        let mut cycle = [0usize; 5];
        let mut cycle_len = 0usize;
        let mut current = anchor;
        while cycle_len < 5 {
            cycle[cycle_len] = current;
            cycle_len += 1;
            let next = usize::from(rotation[current]);
            if next >= 5 || next == current {
                break;
            }
            current = next;
            if current == anchor {
                break;
            }
        }
        if cycle_len < 2 {
            return 0;
        }
        // Every defender in the cycle takes over the next one's assignment.
        let mut new_matchups = matchups;
        for index in 0..cycle_len {
            new_matchups[cycle[index]] = matchups[cycle[(index + 1) % cycle_len]];
        }
        let observation = self.team_policy_observation(def_idx);
        let candidates = [matchups, new_matchups];
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::DominoRotation>(observation.side),
            &observation,
            &candidates,
            &new_matchups,
            |m| Some(*m),
            |m| candidates.contains(m),
        );
        let Some(new_matchups) =
            self.accept_policy::<execution_hooks::DominoRotation>(def_idx, proposed)
        else {
            return 0;
        };
        let moved = new_matchups
            .iter()
            .zip(matchups.iter())
            .filter(|(a, b)| a != b)
            .count() as u8;
        if moved > 0 {
            self.state.defense_plans[def_idx].set_matchups(new_matchups);
        }
        moved
    }

    /// 单拍防守协调：解析当前 PnR 覆盖规则，执行一次性换防、Pre-Switch、Scram Switch 与 Peel Switch，
    /// 并确定弱侧协防人与持球人防守者的位置
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn coordinate_defense(
        &mut self,
        def_idx: usize,
        off_idx: usize,
        handler_pos_idx: usize,
        handler_r: u8,
        handler_xy: (f64, f64),
        handler_is_driving: bool,
        in_frontcourt: bool,
        active_ball_screen: Option<(usize, usize)>,
        active_screener_pos: Option<usize>,
        active_screen_target_pos: Option<usize>,
        active_screen_xy: Option<(f64, f64)>,
        full_press: bool,
        off_xy: &[(f64, f64); 5],
        def_xy: &[(f64, f64); 5],
        def_active: &[bool; 5],
        attack_dir: f64,
    ) -> DefenseCoordination {
        let gp_idx_opt = self
            .defenses
            .index_of(&self.state.defense_plans[def_idx].gameplan_id());

        let gp_base_scheme = gp_idx_opt.map_or(0, |i| self.defenses.0[i].base_scheme);
        let gp_switch_max_hdiff = gp_idx_opt.map(|i| self.defenses.0[i].switch_max_height_diff_cm);
        let gp_pre_switch = gp_idx_opt.is_some_and(|i| self.defenses.0[i].pre_switch_enabled);
        let gp_pre_switch_radius =
            gp_idx_opt.map_or(0.0, |i| self.defenses.0[i].pre_switch_trigger_radius_m);
        let gp_scram_switch = gp_idx_opt.is_some_and(|i| self.defenses.0[i].scram_switch_enabled);
        let gp_peel_switch = gp_idx_opt.is_some_and(|i| self.defenses.0[i].peel_switch_enabled);
        let (legacy_coverage, mut local_rule_idx) = if gp_base_scheme == 3 {
            (PnrCoverageKind::Drop, 0xFFFF)
        } else if let Some(gp) = gp_idx_opt.map(|i| &self.defenses.0[i]) {
            let h_def_pos = (0..5)
                .find(|&dp| {
                    self.state.defense_plans[def_idx].matchups()[dp] as usize == handler_pos_idx
                })
                .unwrap_or(0);
            let scr_pos = active_screener_pos.unwrap_or(4);
            let s_def_pos = (0..5)
                .find(|&dp| self.state.defense_plans[def_idx].matchups()[dp] as usize == scr_pos)
                .unwrap_or(4);
            let h_rank = if handler_r != ROSTER_IDX_NONE {
                (handler_r as usize).saturating_sub(off_idx * 15)
            } else {
                0
            };
            let sr = self.state.team_states[off_idx].active_lineup_slots[scr_pos];
            let s_rank = if sr != ROSTER_IDX_NONE {
                (sr as usize).saturating_sub(off_idx * 15)
            } else {
                h_rank
            };
            let hdr = self.state.team_states[def_idx].active_lineup_slots[h_def_pos];
            let sdr = self.state.team_states[def_idx].active_lineup_slots[s_def_pos];
            let hd_rank = if hdr != ROSTER_IDX_NONE {
                (hdr as usize).saturating_sub(def_idx * 15)
            } else {
                0
            };
            let sd_rank = if sdr != ROSTER_IDX_NONE {
                (sdr as usize).saturating_sub(def_idx * 15)
            } else {
                0
            };
            if let (Some(h_snap), Some(s_snap), Some(hd_snap), Some(sd_snap)) = (
                self.teams[off_idx].players.get(h_rank),
                self.teams[off_idx].players.get(s_rank),
                self.teams[def_idx].players.get(hd_rank),
                self.teams[def_idx].players.get(sd_rank),
            ) {
                let score_diff = (self.state.team_states[off_idx].score_on_court as i32)
                    - (self.state.team_states[def_idx].score_on_court as i32);
                let pctx = PnrEvalContext {
                    handler: h_snap,
                    screener: s_snap,
                    screener_def: sd_snap,
                    matchup_height_diff_cm: (s_snap.physical.height_cm
                        - hd_snap.physical.height_cm)
                        .abs(),
                    shot_clock_ds: self.state.shot_clock_ds.unwrap_or(240) as f64,
                    game_clock_ds: self.state.game_clock_ds as f64,
                    score_diff: score_diff as f64,
                    defender_fouls: if hdr != ROSTER_IDX_NONE {
                        self.state.players[hdr as usize].personal_fouls as f64
                    } else {
                        0.0
                    },
                };
                let adaptive_cov = self.state.defense_plans[def_idx].adaptive_coverage();
                resolve_pnr_coverage(
                    gp,
                    self.state.defense_plans[def_idx].pnr_rule_override(),
                    &adaptive_cov,
                    &pctx,
                )
            } else {
                (PnrCoverageKind::Drop, 0xFFFF)
            }
        } else {
            (PnrCoverageKind::Drop, 0xFFFF)
        };
        let team = self.team_policy_observation(def_idx);
        let active_pnr_cov = if gp_base_scheme == 3
            || self.state.defense_plans[def_idx]
                .pnr_rule_override()
                .is_some()
        {
            legacy_coverage
        } else {
            let choices = [
                PnrCoverageKind::Drop,
                PnrCoverageKind::HighShowAndRecover,
                PnrCoverageKind::Blitz,
                PnrCoverageKind::Switch,
                PnrCoverageKind::Ice,
            ];
            let proposed = execution_hooks::decide_without_rng(
                self.policies.at::<execution_hooks::PnrCoverage>(team.side),
                &team,
                &choices,
                &legacy_coverage,
                |cov| Some(*cov),
                |cov| choices.contains(cov),
            );
            let coverage = Self::accept_policy_at::<execution_hooks::PnrCoverage>(
                &mut self.first_policy_rejection,
                self.state.sim_tick,
                def_idx,
                proposed,
            )
            .unwrap_or(PnrCoverageKind::Drop);
            if coverage != legacy_coverage {
                local_rule_idx = 0xFFFF;
            }
            coverage
        };
        let active_pnr_cov = if gp_base_scheme != 3
            && in_frontcourt
            && self.state.screen_ready_ticks[off_idx] == 1
        {
            let side = Self::policy_side(def_idx);
            let has_custom_cov = self
                .decision_router
                .has_custom_provider(side, crate::decision::DecisionKind::DefenseScheme);
            let mut coverage = active_pnr_cov;
            if self
                .decision_router
                .should_invoke(side, crate::decision::DecisionKind::DefenseScheme)
            {
                let choices = [
                    PnrCoverageKind::Drop,
                    PnrCoverageKind::HighShowAndRecover,
                    PnrCoverageKind::Blitz,
                    PnrCoverageKind::Switch,
                    PnrCoverageKind::Ice,
                ];
                let mut dctx = std::collections::BTreeMap::new();
                dctx.insert("sub_decision".to_string(), "pnr_coverage".to_string());
                let legal: Vec<crate::decision::LegalAction> = choices
                    .iter()
                    .map(|&cov| {
                        let (id, label, desc) = match cov {
                            PnrCoverageKind::Drop => ("drop", "Drop", "Big drops to protect paint"),
                            PnrCoverageKind::HighShowAndRecover => (
                                "high_show_and_recover",
                                "Show & Recover",
                                "Big hedges high then recovers",
                            ),
                            PnrCoverageKind::Blitz => {
                                ("blitz", "Blitz", "Trap ball-handler aggressively")
                            }
                            PnrCoverageKind::Switch => {
                                ("switch", "Switch", "Switch screener and handler matchups")
                            }
                            PnrCoverageKind::Ice => (
                                "ice",
                                "Ice",
                                "Force ball-handler away from screen toward sideline",
                            ),
                        };
                        crate::decision::LegalAction {
                            id: id.to_string(),
                            label: label.to_string(),
                            description: desc.to_string(),
                            code_score: Some(if cov == coverage { 1.0 } else { 0.4 }),
                        }
                    })
                    .collect();
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_decision(
                    def_idx,
                    crate::decision::DecisionKind::DefenseScheme,
                    None,
                    "Choose the pick-and-roll defensive coverage for the active ball screen.",
                    legal,
                    dctx,
                    &mut rng,
                ) {
                    if has_custom_cov {
                        let next_cov = match chosen_id.as_str() {
                            "drop" => PnrCoverageKind::Drop,
                            "high_show_and_recover" => PnrCoverageKind::HighShowAndRecover,
                            "blitz" => PnrCoverageKind::Blitz,
                            "switch" => PnrCoverageKind::Switch,
                            "ice" => PnrCoverageKind::Ice,
                            _ => coverage,
                        };
                        if next_cov != coverage {
                            local_rule_idx = 0xFFFF;
                            coverage = next_cov;
                        }
                    }
                }
            }
            coverage
        } else {
            active_pnr_cov
        };
        if let Some(plan_index) = gp_idx_opt.filter(|_| local_rule_idx != 0xFFFF) {
            let rule_index =
                pnr_rule_dict_offset(&self.defenses.0, plan_index) + usize::from(local_rule_idx);
            self.transient_def_rule_idx = u16::try_from(rule_index).unwrap_or(0xFFFF);
        }

        let protected_targets = self.state.defense_plans[def_idx].protect_targets();
        let is_protected = |defenses: &[CompiledDefenseGameplan],
                            roster_idx,
                            snapshot: &CompiledPlayerSnapshot| {
            protected_targets.as_slice().contains(&roster_idx)
                || gp_idx_opt.is_some_and(|i| is_protected_defender(&defenses[i], snapshot))
        };
        // 教练手动对位锁：涉及被锁定防守人或被锁定进攻人的任何换防一律跳过
        let [locked_defender, locked_attacker] =
            self.state.defense_plans[def_idx].manual_matchup_lock();
        let locked_def_pos = (locked_defender != ROSTER_IDX_NONE)
            .then(|| {
                self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .position(|&r| r == locked_defender)
            })
            .flatten();
        let locked_off_pos = (locked_attacker != ROSTER_IDX_NONE)
            .then(|| {
                self.state.team_states[off_idx]
                    .active_lineup_slots
                    .iter()
                    .position(|&r| r == locked_attacker)
            })
            .flatten();
        let matchup_swap_allowed = |matchups: [u8; 5], a: usize, b: usize| {
            locked_def_pos != Some(a)
                && locked_def_pos != Some(b)
                && locked_off_pos != Some(usize::from(matchups[a]))
                && locked_off_pos != Some(usize::from(matchups[b]))
        };

        let tick = self.state.sim_tick;
        // One-shot PnR / off-ball screen defensive switch (never oscillates tick-to-tick)
        if in_frontcourt
            && gp_base_scheme != 3
            && (active_pnr_cov == PnrCoverageKind::Switch || gp_base_scheme == 1)
            && self.state.play_screen_contact_ds[off_idx] == 2
        {
            if let (Some(scr_pos), Some(tgt_pos)) = (active_screener_pos, active_screen_target_pos)
            {
                if scr_pos != tgt_pos {
                    let dh_opt = (0..5).find(|&dp| {
                        self.state.defense_plans[def_idx].matchups()[dp] as usize == tgt_pos
                    });
                    let ds_opt = (0..5).find(|&dp| {
                        self.state.defense_plans[def_idx].matchups()[dp] as usize == scr_pos
                    });
                    if let (Some(dh), Some(ds)) = (dh_opt, ds_opt) {
                        let dhr = self.state.team_states[def_idx].active_lineup_slots[dh];
                        let dsr = self.state.team_states[def_idx].active_lineup_slots[ds];
                        let tr = self.state.team_states[off_idx].active_lineup_slots[tgt_pos];
                        let sr = self.state.team_states[off_idx].active_lineup_slots[scr_pos];
                        if dhr != ROSTER_IDX_NONE
                            && dsr != ROSTER_IDX_NONE
                            && tr != ROSTER_IDX_NONE
                            && sr != ROSTER_IDX_NONE
                            && dh != ds
                        {
                            let h_diff_ok = if gp_base_scheme == 1 {
                                true
                            } else if let Some(max_hdiff) = gp_switch_max_hdiff {
                                let t_snap = &self.teams[off_idx].players
                                    [(tr as usize).saturating_sub(off_idx * 15)];
                                let dh_snap = &self.teams[def_idx].players
                                    [(dhr as usize).saturating_sub(def_idx * 15)];
                                let ds_snap = &self.teams[def_idx].players
                                    [(dsr as usize).saturating_sub(def_idx * 15)];
                                (t_snap.physical.height_cm - ds_snap.physical.height_cm).abs()
                                    <= max_hdiff
                                    && (dh_snap.physical.height_cm - ds_snap.physical.height_cm)
                                        .abs()
                                        <= max_hdiff + 6.0
                            } else {
                                false
                            };
                            let handoff_range_ok = {
                                let p_ds = &self.state.players[usize::from(dsr)];
                                let p_tr = &self.state.players[usize::from(tr)];
                                libm::hypot(p_ds.x_m - p_tr.x_m, p_ds.y_m - p_tr.y_m) <= 4.5
                            };
                            if h_diff_ok
                                && handoff_range_ok
                                && !protected_targets.as_slice().contains(&dhr)
                                && !protected_targets.as_slice().contains(&dsr)
                                && matchup_swap_allowed(
                                    self.state.defense_plans[def_idx].matchups(),
                                    dh,
                                    ds,
                                )
                                && self.decide_switch_assignment(
                                    def_idx,
                                    team,
                                    execution_hooks::SwitchCue::ScreenContact,
                                    dh,
                                    ds,
                                    self.state.defense_plans[def_idx].matchups(),
                                )
                            {
                                self.state.defense_plans[def_idx]
                                    .matchups_mut()
                                    .swap(dh, ds);
                                // Brief single-shot communication/weight-transfer beat if switching
                                // defenders must reverse momentum onto their new assignment.
                                let tr_xy = (
                                    self.state.players[usize::from(tr)].x_m,
                                    self.state.players[usize::from(tr)].y_m,
                                );
                                let sr_xy = (
                                    self.state.players[usize::from(sr)].x_m,
                                    self.state.players[usize::from(sr)].y_m,
                                );
                                for (def_r, new_xy) in [(dsr, tr_xy), (dhr, sr_xy)] {
                                    let dp = &mut self.state.players[usize::from(def_r)];
                                    let spd = libm::hypot(dp.vx_m_s, dp.vy_m_s);
                                    let dx = new_xy.0 - dp.x_m;
                                    let dy = new_xy.1 - dp.y_m;
                                    let dist = libm::hypot(dx, dy);
                                    if dp.contact_recovery_ticks == 0 && spd > 1.2 && dist > 0.3 {
                                        let cos = (dp.vx_m_s * dx + dp.vy_m_s * dy) / (spd * dist);
                                        if cos < 0.35 {
                                            dp.contact_recovery_ticks = 2;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Precompute low-man & secondary help defender slots by estimated time-to-arrive (TTA)
        // at the rim-protection spot using each defender's speed and current velocity vector.
        let mut low_man_def_pos = None;
        let mut second_help_def_pos = None;
        let mut low_man_choices = [None; 6];
        let mut low_man_count = 1;
        let mut best_tta = f64::INFINITY;
        let mut second_tta = f64::INFINITY;
        let coord_rim_xy = self.geom.rim_xy(attack_dir);
        let rim_protect_xy = (
            coord_rim_xy.0 - attack_dir * 1.35,
            self.state.ball.position_m[1] * 0.35,
        );
        for dp in 0..5 {
            let opp = (self.state.defense_plans[def_idx].matchups()[dp] as usize).min(4);
            if opp == handler_pos_idx || active_screener_pos == Some(opp) {
                continue;
            }
            let dr = self.state.team_states[def_idx].active_lineup_slots[dp];
            if dr != ROSTER_IDX_NONE {
                low_man_choices[low_man_count] = Some(dp as u8);
                low_man_count += 1;
                let pr = &self.state.players[dr as usize];
                let d_snap = &self.teams[def_idx].players[(dr as usize) % 15];
                let dx = rim_protect_xy.0 - pr.x_m;
                let dy = rim_protect_xy.1 - pr.y_m;
                let dist_help = libm::hypot(dx, dy);
                let max_spd = 4.6 + (f64::from(d_snap.attributes[AttrIdx::TopSpeed]) / 99.0) * 2.4;
                let v_toward =
                    ((pr.vx_m_s * dx + pr.vy_m_s * dy) / dist_help.max(0.1)).clamp(-2.0, 2.5);
                let weak_side_credit = if opp < 5
                    && self.state.ball.position_m[1].abs() >= 1.2
                    && off_xy[opp].1 * self.state.ball.position_m[1] < 0.0
                {
                    0.55
                } else if opp < 5 && self.state.ball.position_m[1].abs() < 1.2 {
                    0.15
                } else {
                    0.0
                };
                let tta = (dist_help / (max_spd + 0.35 * v_toward).max(2.5) - weak_side_credit)
                    .max(0.0);
                if tta < best_tta {
                    second_tta = best_tta;
                    second_help_def_pos = low_man_def_pos;
                    best_tta = tta;
                    low_man_def_pos = Some(dp);
                } else if tta < second_tta {
                    second_tta = tta;
                    second_help_def_pos = Some(dp);
                }
            }
        }

        let proposed = execution_hooks::decide_without_rng(
            self.policies.at::<execution_hooks::LowMan>(team.side),
            &team,
            &low_man_choices[..low_man_count],
            &low_man_def_pos,
            |slot| Some(slot.map(|s| s as u8)),
            |value| low_man_choices[..low_man_count].contains(value),
        );
        let mut low_man_def_pos = Self::accept_policy_at::<execution_hooks::LowMan>(
            &mut self.first_policy_rejection,
            tick,
            def_idx,
            proposed,
        )
        .flatten()
        .map(usize::from);
        if in_frontcourt
            && low_man_count > 1
            && (self.state.possession_tick <= 2
                || self.state.screen_ready_ticks[off_idx] == 1
                || self.state.sim_tick.is_multiple_of(10))
        {
            let side = Self::policy_side(def_idx);
            let has_custom_lm = self
                .decision_router
                .has_custom_provider(side, crate::decision::DecisionKind::DefensiveDecision);
            if self
                .decision_router
                .should_invoke(side, crate::decision::DecisionKind::DefensiveDecision)
            {
                let mut dctx = std::collections::BTreeMap::new();
                dctx.insert("sub_decision".to_string(), "low_man_assignment".to_string());
                let mut legal = Vec::with_capacity(low_man_count);
                for &opt in &low_man_choices[..low_man_count] {
                    let (id, label) = match opt {
                        Some(s) => (format!("low_man_slot_{s}"), format!("Low Man Slot {s}")),
                        None => ("no_low_man".to_string(), "No Low Man".to_string()),
                    };
                    legal.push(crate::decision::LegalAction {
                        id,
                        label,
                        description: "Designate weak-side low-man help defender".to_string(),
                        code_score: Some(if opt.map(usize::from) == low_man_def_pos {
                            1.0
                        } else {
                            0.4
                        }),
                    });
                }
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_decision(
                    def_idx,
                    crate::decision::DecisionKind::DefensiveDecision,
                    None,
                    "Choose the weak-side low-man help defender.",
                    legal,
                    dctx,
                    &mut rng,
                ) {
                    if has_custom_lm {
                        if chosen_id == "no_low_man" {
                            low_man_def_pos = None;
                        } else if let Some(rest) = chosen_id.strip_prefix("low_man_slot_") {
                            if let Ok(s) = rest.parse::<u8>() {
                                if low_man_choices[..low_man_count].contains(&Some(s)) {
                                    low_man_def_pos = Some(usize::from(s));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Dynamic Pre-Switch, Scram-Switch, and Peel-Switch (§5.3)
        if in_frontcourt && gp_base_scheme != 3 && gp_idx_opt.is_some() {
                if gp_pre_switch
                    && self.state.screen_ready_ticks[off_idx] == 0
                    && self.state.play_screen_contact_ds[off_idx] == 0
                {
                    if let Some((scr_p, tgt_p)) = active_ball_screen {
                        let d_scr_h = libm::hypot(
                            off_xy[scr_p].0 - off_xy[tgt_p].0,
                            off_xy[scr_p].1 - off_xy[tgt_p].1,
                        );
                        if d_scr_h <= gp_pre_switch_radius && d_scr_h > 1.25 {
                            let dh_opt = (0..5).find(|&dp| {
                                self.state.defense_plans[def_idx].matchups()[dp] as usize == tgt_p
                            });
                            let ds_opt = (0..5).find(|&dp| {
                                self.state.defense_plans[def_idx].matchups()[dp] as usize == scr_p
                            });
                            if let (Some(dh), Some(ds)) = (dh_opt, ds_opt) {
                                let dhr = self.state.team_states[def_idx].active_lineup_slots[dh];
                                let dsr = self.state.team_states[def_idx].active_lineup_slots[ds];
                                if dhr != ROSTER_IDX_NONE && dsr != ROSTER_IDX_NONE {
                                    let dh_snap = &self.teams[def_idx].players
                                        [(dhr as usize).saturating_sub(def_idx * 15)];
                                    let ds_snap = &self.teams[def_idx].players
                                        [(dsr as usize).saturating_sub(def_idx * 15)];
                                    if is_protected(&self.defenses.0, dhr, dh_snap)
                                        || is_protected(&self.defenses.0, dsr, ds_snap)
                                    {
                                        let mut alt_dp = None;
                                        let mut alt_d = 99.0_f64;
                                        for cand_dp in 0..5 {
                                            if cand_dp == dh || cand_dp == ds {
                                                continue;
                                            }
                                            let cr = self.state.team_states[def_idx]
                                                .active_lineup_slots[cand_dp];
                                            if cr != ROSTER_IDX_NONE
                                                && def_active[cand_dp]
                                                && matchup_swap_allowed(
                                                    self.state.defense_plans[def_idx].matchups(),
                                                    dh,
                                                    cand_dp,
                                                )
                                                && matchup_swap_allowed(
                                                    self.state.defense_plans[def_idx].matchups(),
                                                    ds,
                                                    cand_dp,
                                                )
                                            {
                                                let cs = &self.teams[def_idx].players
                                                    [(cr as usize).saturating_sub(def_idx * 15)];
                                                if !is_protected(&self.defenses.0, cr, cs) {
                                                    let d_to_s = libm::hypot(
                                                        def_xy[cand_dp].0 - off_xy[scr_p].0,
                                                        def_xy[cand_dp].1 - off_xy[scr_p].1,
                                                    );
                                                    if d_to_s < alt_d {
                                                        alt_d = d_to_s;
                                                        alt_dp = Some(cand_dp);
                                                    }
                                                }
                                            }
                                        }
                                        let ds_prot = is_protected(&self.defenses.0, dsr, ds_snap);
                                        let adp_allowed = if let Some(adp) = alt_dp {
                                            let from = if ds_prot { ds } else { dh };
                                            let matchups_snap =
                                                self.state.defense_plans[def_idx].matchups();
                                            self.decide_switch_assignment(
                                                def_idx,
                                                team,
                                                execution_hooks::SwitchCue::PreSwitch,
                                                from,
                                                adp,
                                                matchups_snap,
                                            )
                                            .then_some(adp)
                                        } else {
                                            None
                                        };
                                        if let Some(adp) = adp_allowed {
                                            if ds_prot {
                                                self.state.defense_plans[def_idx]
                                                    .matchups_mut()
                                                    .swap(ds, adp);
                                                self.transient_debug_flags[def_idx * 5 + ds] |= 1;
                                            } else {
                                                self.state.defense_plans[def_idx]
                                                    .matchups_mut()
                                                    .swap(dh, adp);
                                                self.transient_debug_flags[def_idx * 5 + dh] |= 1;
                                            }
                                            self.transient_debug_flags[def_idx * 5 + adp] |= 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if gp_scram_switch {
                    let mut mismatch_dp = None;
                    for dp in 0..5 {
                        let opp_p =
                            (self.state.defense_plans[def_idx].matchups()[dp] as usize).min(4);
                        let dr = self.state.team_states[def_idx].active_lineup_slots[dp];
                        let or = self.state.team_states[off_idx].active_lineup_slots[opp_p];
                        if dr != ROSTER_IDX_NONE && or != ROSTER_IDX_NONE {
                            let d_snap = &self.teams[def_idx].players
                                [(dr as usize).saturating_sub(def_idx * 15)];
                            let o_snap = &self.teams[off_idx].players
                                [(or as usize).saturating_sub(off_idx * 15)];
                            if self
                                .geom
                                .dist_to_rim(off_xy[opp_p].0, off_xy[opp_p].1, attack_dir)
                                < 3.8
                                && o_snap.physical.height_cm - d_snap.physical.height_cm >= 14.0
                            {
                                mismatch_dp = Some(dp);
                                break;
                            }
                        }
                    }
                    if let Some(mdp) = mismatch_dp {
                        for bdp in 0..5 {
                            if bdp == mdp {
                                continue;
                            }
                            let opp_b =
                                (self.state.defense_plans[def_idx].matchups()[bdp] as usize).min(4);
                            let br = self.state.team_states[def_idx].active_lineup_slots[bdp];
                            if br != ROSTER_IDX_NONE
                                && opp_b != handler_pos_idx
                                && self.geom.dist_to_rim(
                                    off_xy[opp_b].0,
                                    off_xy[opp_b].1,
                                    attack_dir,
                                ) > 4.2
                            {
                                let b_snap = &self.teams[def_idx].players
                                    [(br as usize).saturating_sub(def_idx * 15)];
                                if b_snap.physical.height_cm >= 200.0
                                    && matchup_swap_allowed(
                                        self.state.defense_plans[def_idx].matchups(),
                                        mdp,
                                        bdp,
                                    )
                                    && self.decide_switch_assignment(
                                        def_idx,
                                        team,
                                        execution_hooks::SwitchCue::Scram,
                                        mdp,
                                        bdp,
                                        self.state.defense_plans[def_idx].matchups(),
                                    )
                                {
                                    self.state.defense_plans[def_idx]
                                        .matchups_mut()
                                        .swap(mdp, bdp);
                                    self.transient_debug_flags[def_idx * 5 + mdp] |= 1 << 1;
                                    self.transient_debug_flags[def_idx * 5 + bdp] |= 1 << 1;
                                    break;
                                }
                            }
                        }
                    }
                }
                if gp_peel_switch && handler_is_driving {
                    if let (Some(h_def_pos), Some(lm)) = (
                        (0..5).find(|&dp| {
                            self.state.defense_plans[def_idx].matchups()[dp] as usize
                                == handler_pos_idx
                        }),
                        low_man_def_pos,
                    ) {
                        let d_h_rim = self
                            .geom
                            .dist_to_rim(handler_xy.0, handler_xy.1, attack_dir);
                        let d_hd_rim = self.geom.dist_to_rim(
                            def_xy[h_def_pos].0,
                            def_xy[h_def_pos].1,
                            attack_dir,
                        );
                        if d_h_rim < 3.6
                            && d_hd_rim > d_h_rim + 0.35
                            && libm::hypot(def_xy[lm].0 - handler_xy.0, def_xy[lm].1 - handler_xy.1)
                                < 2.25
                            && matchup_swap_allowed(
                                self.state.defense_plans[def_idx].matchups(),
                                h_def_pos,
                                lm,
                            )
                            && self.decide_switch_assignment(
                                def_idx,
                                team,
                                execution_hooks::SwitchCue::Peel,
                                h_def_pos,
                                lm,
                                self.state.defense_plans[def_idx].matchups(),
                            )
                        {
                            self.state.defense_plans[def_idx]
                                .matchups_mut()
                                .swap(h_def_pos, lm);
                            self.transient_debug_flags[def_idx * 5 + h_def_pos] |= 1 << 2;
                            self.transient_debug_flags[def_idx * 5 + lm] |= 1 << 2;
                        }
                    }
                }
        }

        let on_ball_def_pos = (0..5).find(|&dp| {
            self.state.defense_plans[def_idx].matchups()[dp] as usize == handler_pos_idx
                && def_active[dp]
        });
        let on_ball_def_xy = on_ball_def_pos
            .map_or((handler_xy.0 + attack_dir * 1.0, handler_xy.1), |dp| {
                def_xy[dp]
            });
        let opponent_id = self.teams[off_idx].team_id.as_str();
        let caught_above_break = handler_r != ROSTER_IDX_NONE
            && self.state.players[usize::from(handler_r)].action_state == PlayerActionState::Catch
            && self
                .geom
                .is_three_pointer(handler_xy.0, handler_xy.1, attack_dir)
            && handler_xy.1.abs() < self.geom.corner_three_dist_m;
        let double_on_catch = caught_above_break
            && self
                .opponent_adjustment_of_kind(
                    def_idx,
                    opponent_id,
                    OpponentAdjustmentV2::DoubleOnCatch,
                )
                .is_some_and(|adjustment| {
                    adjustment.strength > 0.0
                        && adjustment
                            .target
                            .is_none_or(|target| usize::from(target) == handler_pos_idx)
                });
        let sideline_press = full_press
            && self.sideline_trap_enabled(def_idx)
            && handler_xy.1.abs() >= self.geom.half_width_m - 2.8
            && in_frontcourt;
        let double_eligible = core::array::from_fn(|dp| {
            (double_on_catch || sideline_press)
                && Some(dp) != on_ball_def_pos
                && def_active[dp]
                && locked_def_pos != Some(dp)
                && locked_off_pos
                    != Some(usize::from(
                        self.state.defense_plans[def_idx].matchups()[dp],
                    ))
        });
        let mut double_team_def_pos = None;
        if double_on_catch || sideline_press {
            double_team_def_pos = (0..5).filter(|&dp| double_eligible[dp]).min_by(|&a, &b| {
                let da = libm::hypot(def_xy[a].0 - handler_xy.0, def_xy[a].1 - handler_xy.1);
                let db = libm::hypot(def_xy[b].0 - handler_xy.0, def_xy[b].1 - handler_xy.1);
                da.total_cmp(&db)
            });
        }
        let per_opp_sag =
            self.opponent_adjustment_of_kind(def_idx, opponent_id, OpponentAdjustmentV2::PerOppSag);
        let per_opp_sag_target = per_opp_sag.and_then(|adjustment| {
            if adjustment.strength <= 0.0 {
                return None;
            }
            adjustment
                .target
                .map(usize::from)
                .filter(|&target| {
                    target < 5
                        && self.state.team_states[off_idx].active_lineup_slots[target]
                            != ROSTER_IDX_NONE
                })
                .or_else(|| {
                    (0..5)
                        .filter(|&pos| {
                            self.state.team_states[off_idx].active_lineup_slots[pos]
                                != ROSTER_IDX_NONE
                        })
                        .min_by_key(|&pos| {
                            let roster = self.state.team_states[off_idx].active_lineup_slots[pos];
                            self.teams[off_idx].players[usize::from(roster) % 15].attributes
                                [AttrIdx::ThreePoint]
                        })
                })
        });
        let sag_eligible = core::array::from_fn(|slot| {
            per_opp_sag.is_some_and(|adjustment| adjustment.strength > 0.0)
                && self.state.team_states[off_idx].active_lineup_slots[slot] != ROSTER_IDX_NONE
        });
        let observation = execution_hooks::DefenseCoordinationObservation {
            team,
            handler_slot: handler_pos_idx as u8,
            matchups: self.state.defense_plans[def_idx].matchups(),
            double_eligible,
            sag_eligible,
        };
        let defaults = execution_hooks::DefenseAssignments {
            double_team: double_team_def_pos.map(|dp| dp as u8),
            sag_target: per_opp_sag_target.map(|op| op as u8),
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::CoordinateDefense>(team.side),
            &observation,
            &[],
            &defaults,
            |choices| Some(*choices),
            |choices| {
                choices
                    .double_team
                    .is_none_or(|s| double_eligible.get(usize::from(s)) == Some(&true))
                    && choices
                        .sag_target
                        .is_none_or(|s| sag_eligible.get(usize::from(s)) == Some(&true))
            },
        );
        let choices = self.accept_policy::<execution_hooks::CoordinateDefense>(def_idx, proposed);
        let double_team_def_pos = choices.and_then(|c| c.double_team).map(usize::from);
        let per_opp_sag_target = choices.and_then(|c| c.sag_target).map(usize::from);
        #[cfg(test)]
        let low_man_probe = low_man_def_pos.map(|slot| slot as u8);
        #[cfg(test)]
        let double_team_probe = double_team_def_pos.map(|slot| slot as u8);
        let zone_roles = if gp_base_scheme == 3 && in_frontcourt {
            let legacy_roles = self.zone_role_map(def_idx);
            let proposed = execution_hooks::decide_without_rng(
                self.policies.at::<execution_hooks::ZoneRoles>(team.side),
                &team,
                &[],
                &legacy_roles,
                |roles| Some(*roles),
                |roles| {
                    let mut used = [false; 5];
                    for (slot, &role) in roles.iter().enumerate() {
                        if !def_active[slot] {
                            continue;
                        }
                        let Some(taken) = used.get_mut(usize::from(role)) else {
                            return false;
                        };
                        if *taken {
                            return false;
                        }
                        *taken = true;
                    }
                    true
                },
            );
            self.accept_policy::<execution_hooks::ZoneRoles>(def_idx, proposed)
                .unwrap_or(legacy_roles)
        } else {
            [0, 1, 2, 3, 4]
        };
        DefenseCoordination {
            #[cfg(test)]
            probe: DefenseResponsibilityProbe {
                low_man: low_man_probe,
                double_team: double_team_probe,
                zone_roles,
                matchups: self.state.defense_plans[def_idx].matchups(),
            },
            zone_roles,
            plan_index: gp_idx_opt,
            base_scheme: gp_base_scheme,
            active_pnr_cov,
            active_screener_pos,
            active_screen_xy,
            low_man_def_pos,
            second_help_def_pos: second_help_def_pos.filter(|&sp| Some(sp) != low_man_def_pos),
            double_team_def_pos,
            per_opp_sag_target,
            per_opp_sag_strength: per_opp_sag.map_or(0.0, |adjustment| adjustment.strength),
            on_ball_def_xy,
        }
    }

    /// Resolve a true 2-3 zone by player skill rather than assuming lineup
    /// slots already correspond to guard/wing/center roles. The returned
    /// array maps each lineup slot to an anchor role: two guards (0-1), two
    /// wings (2-3), and the best rim protector (4). Fixed arrays keep this
    /// deterministic and allocation-free in the 10 Hz loop.
    fn zone_role_map(&self, def_idx: usize) -> [u8; 5] {
        let lineup = self.state.team_states[def_idx].active_lineup_slots;
        let mut roles = [0u8, 1, 2, 3, 4];
        let mut available = [false; 5];
        for (slot, &roster) in lineup.iter().enumerate() {
            available[slot] = roster != ROSTER_IDX_NONE;
        }
        let snapshot_at = |slot: usize| {
            let rank = usize::from(lineup[slot]).saturating_sub(def_idx * 15);
            self.teams[def_idx].players.get(rank)
        };
        let center = (0..5).filter(|&slot| available[slot]).max_by(|&a, &b| {
            let score = |slot| {
                snapshot_at(slot).map_or(f64::NEG_INFINITY, |player| {
                    player.functional.scores[7]
                        + player.physical.height_cm * 0.08
                        + player.physical.standing_reach_cm * 0.025
                })
            };
            score(a).total_cmp(&score(b)).then_with(|| b.cmp(&a))
        });
        if let Some(center) = center {
            roles[center] = 4;
            available[center] = false;
        }
        for role in 0..2u8 {
            let best = (0..5).filter(|&slot| available[slot]).max_by(|&a, &b| {
                let score = |slot| {
                    snapshot_at(slot).map_or(f64::NEG_INFINITY, |player| {
                        player.functional.scores[6] + player.functional.scores[8] * 0.35
                    })
                };
                score(a).total_cmp(&score(b)).then_with(|| b.cmp(&a))
            });
            if let Some(slot) = best {
                roles[slot] = role;
                available[slot] = false;
            }
        }
        let mut wing_role = 2u8;
        for slot in 0..5 {
            if available[slot] {
                roles[slot] = wing_role.min(3);
                wing_role = wing_role.saturating_add(1);
            }
        }
        roles
    }

    /// 单名防守人的运动学目标：退防、2-3 联防、持球防守、换防后的掩护人防守、弱侧协防三角与绕掩护
    #[allow(clippy::too_many_arguments)]
    /// Lane count (deciseconds) at which a defender is steered out of the extended lane so the
    /// NBA defensive-three-second count resets before it reaches 30 ds. Chosen on evidence: 14 ds
    /// with the momentum-side exit left 4 calls in 3 diagnostic games against 17 before the fix;
    /// a distance-adaptive trigger (10..20 ds) with a sticky committed exit was tried and rejected
    /// because it raised the calls to 25.
    pub(in crate::engine) const DEF_3S_TAP_OUT_DS: u16 = 14;
    /// The lane is extended beyond the ENDLINE by this margin for the defensive count (Rule 10 §VII).
    pub(in crate::engine) const DEF_3S_LANE_EXTEND_M: f64 = 1.2192;
    /// Clearance kept beyond the lane footprint at the tap-out target, so steering error and the
    /// deceleration tail still leave the footprint outside the lane.
    pub(in crate::engine) const DEF_3S_EXIT_MARGIN_M: f64 = 0.6;

    /// NBA defensive-three-second tap-out applied uniformly to every defender whose lane count
    /// reached `DEF_3S_TAP_OUT_DS`, whatever positioning branch produced `plan` (help, low-man
    /// tag, screen navigation, closeout). The exit side is chosen from the player's own position and
    /// lateral momentum, never from the help target: a defender crossing the lane at speed cannot
    /// brake and reverse in time. An existing exit is only kept if the straight route actually
    /// clears the lane before the deadline. An urgent exit supersedes a stale help assignment;
    /// the official three-second count and its exemptions are unchanged.
    pub(in crate::engine) fn paint_tap_out_override(
        &self,
        def_idx: usize,
        r: u8,
        in_frontcourt: bool,
        plan: crate::engine::offense::OffensePlan,
    ) -> (crate::engine::offense::OffensePlan, bool) {
        if !self.ruleset.clocks.defensive_3sec_enabled
            || !in_frontcourt
            || r == ROSTER_IDX_NONE
            || self.state.players[usize::from(r)].paint_timer_ds < Self::DEF_3S_TAP_OUT_DS
        {
            return (plan, false);
        }
        let attack_dir = crate::rules::attack_direction(self.state.quarter, 1 - def_idx);
        let radius = self.teams[def_idx].players[usize::from(r) % 15]
            .physical
            .collision_radius_m();
        let (tx, ty, action, spd_scale, on_ball) = plan;
        let p = &self.state.players[usize::from(r)];
        let footprint_in_lane = |x, y| {
            self.geom.footprint_intersects_paint(
                x,
                y,
                attack_dir,
                Self::DEF_3S_LANE_EXTEND_M,
                radius,
            )
        };
        if !footprint_in_lane(p.x_m, p.y_m) {
            return (plan, false);
        }
        if !footprint_in_lane(tx, ty) {
            // A distant weak-side closeout can have an outside destination yet
            // run lengthwise through the paint for nearly the whole countdown.
            let remaining_s = f64::from(30 - p.paint_timer_ds.min(30)) * 0.1;
            let (dx, dy) = (tx - p.x_m, ty - p.y_m);
            let distance = libm::hypot(dx, dy);
            let speed_along_path = (p.vx_m_s * dx + p.vy_m_s * dy) / distance;
            let reachable = (speed_along_path.max(0.0) * remaining_s
                + 1.7 * remaining_s * remaining_s)
                / distance;
            let fraction = reachable.min(1.0);
            if !footprint_in_lane(p.x_m + dx * fraction, p.y_m + dy * fraction) {
                let delayed_by_help = p.help_target_valid
                    && footprint_in_lane(p.help_committed_xy[0], p.help_committed_xy[1]);
                return (plan, delayed_by_help);
            }
        }
        let (cx, cy) = Self::tap_out_exit_target(
            (p.x_m, p.y_m),
            p.vy_m_s,
            radius,
            attack_dir,
            self.geom.half_length_m,
            (self.geom.paint_length_m, self.geom.paint_width_m),
        );
        let (ex, ey) = self.geom.inbounds_nav_bounds(0.85).clamp(cx, cy);
        ((ex, ey, action, spd_scale.max(0.92), on_ball), true)
    }

    /// Unclamped lane-exit target for the defensive-three-second tap-out. Two exits exist: the lane
    /// edge on the side the player is on or moving toward (position plus 0.35 s of lateral velocity,
    /// never the help target: a defender crossing the lane at speed cannot brake and reverse), and
    /// the free-throw line (the zone's far edge, Rule 10 §VII). The nearer one for the player wins.
    /// A travel-time estimate with velocity carry was tried instead and raised the calls from 4 to 9
    /// in the same three diagnostic games, so the plain distance rule is kept.
    pub(in crate::engine) fn tap_out_exit_target(
        (px, py): (f64, f64),
        vy: f64,
        radius: f64,
        attack_dir: f64,
        half_length_m: f64,
        (paint_length_m, paint_width_m): (f64, f64),
    ) -> (f64, f64) {
        let half_w = paint_width_m * 0.5;
        let y_exit = if py + 0.35 * vy >= 0.0 {
            half_w + radius + Self::DEF_3S_EXIT_MARGIN_M
        } else {
            -(half_w + radius + Self::DEF_3S_EXIT_MARGIN_M)
        };
        let x_exit =
            attack_dir * (half_length_m - paint_length_m - radius - Self::DEF_3S_EXIT_MARGIN_M);
        if (y_exit - py).abs() <= (x_exit - px).abs() {
            (px, y_exit)
        } else {
            (x_exit, py)
        }
    }

    pub(in crate::engine) fn compute_defense_kinematic_target(
        &self,
        ctx: DefenseTargetContext<'_>,
    ) -> DefenseKinematicTarget {
        let DefenseTargetContext {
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
            active_offball_screen,
            attack_dir,
            rim_xy,
            coordination,
            jump_lane_override,
        } = ctx;
        let mut debug_flags = 0u8;
        let on_ball_def_xy = coordination.on_ball_def_xy;
        let gp_opt = coordination.plan_index.map(|i| &self.defenses.0[i]);
        let active_pnr_cov = coordination.active_pnr_cov;
        let active_screener_pos = coordination.active_screener_pos;
        let active_screen_xy = coordination.active_screen_xy;
        let low_man_def_pos = coordination.low_man_def_pos;
        let px = self.state.players[r as usize].x_m;
        let py = self.state.players[r as usize].y_m;
        let bounds = self.geom.inbounds_nav_bounds(0.55);
        let opp_pos = (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
        let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
        let is_on_ball_def = opp_pos == handler_pos_idx;
        let base_scheme = gp_opt.map_or(0, |g| g.base_scheme);

        // Retreat cleanly in transition unless full-court press or tight backcourt ball pickup
        if !in_frontcourt && !full_press {
            if is_on_ball_def {
                if (ball_xy.0 * attack_dir) < -1.0 {
                    return DefenseKinematicTarget::new(
                        attack_dir * 1.8,
                        ball_xy.1.clamp(-3.2, 3.2),
                        None,
                        0.96,
                        true,
                        debug_flags,
                    );
                }
            } else if opp_r != ROSTER_IDX_NONE {
                let mx = self.state.players[opp_r as usize].x_m;
                let my = self.state.players[opp_r as usize].y_m;
                let tx_half = (mx * 0.45 + (rim_xy.0 - attack_dir * 3.8) * 0.55).clamp(
                    -self.geom.half_length_m + 1.5,
                    self.geom.half_length_m - 1.5,
                );
                let final_tx = if attack_dir > 0.0 {
                    tx_half.max(0.6)
                } else {
                    tx_half.min(-0.6)
                };
                return DefenseKinematicTarget::new(
                    final_tx,
                    my * 0.72,
                    None,
                    0.88,
                    false,
                    debug_flags,
                );
            }
        }

        // 传球飞行中的球路扑抢博弈（Jump the Passing Lane）：
        // 具备视野与到达时间可行性的防守人可主动加速扑向传球路径拦截点；
        // 若被接球人迎球截走或传球越过，则自然承担失位代价。
        if (in_frontcourt || full_press)
            && !is_on_ball_def
            && !handler_is_driving
            && low_man_def_pos != Some(p_pos)
            && self.state.xout_timer_ds[def_idx] == 0
            && libm::hypot(px - rim_xy.0, py - rim_xy.1) > 3.8
        {
            if let Some(pass) = self.state.ball.pass_ctx {
                if pass.total_flight_ticks >= 3
                    && pass.pass_kind != crate::physics::pass::HANDOFF
                    && pass.ticks_elapsed < pass.total_flight_ticks
                {
                    let d_rank = (r as usize).saturating_sub(def_idx * 15);
                    if let Some(def_snap) = self.teams[def_idx].players.get(d_rank) {
                        let steal_attr = def_snap.attributes[AttrIdx::Steal];
                        let perim_attr = def_snap.attributes[AttrIdx::PerimeterDefense];
                        let is_receiver_matchup = opp_pos == pass.target_slot.lineup_pos();
                        let rim_cutter_threat = opp_r != ROSTER_IDX_NONE && {
                            let op = &self.state.players[usize::from(opp_r)];
                            libm::hypot(op.x_m - rim_xy.0, op.y_m - rim_xy.1) < 2.2
                        };
                        let heuristic_jump = (is_receiver_matchup && steal_attr >= 68)
                            || (!rim_cutter_threat && steal_attr >= 73 && perim_attr >= 70);
                        let willing_to_jump = jump_lane_override.unwrap_or(heuristic_jump);
                        if willing_to_jump {
                            let duration_s = f64::from(pass.total_flight_ticks.max(1)) * 0.1;
                            let cur_frac = (f64::from(pass.ticks_elapsed)
                                / f64::from(pass.total_flight_ticks.max(1)))
                            .min(1.0);
                            let rem_frac = (1.0 - cur_frac).max(0.0);
                            let max_spd = 4.6
                                + (f64::from(def_snap.attributes[AttrIdx::TopSpeed]) / 99.0) * 2.4;
                            let dp = &self.state.players[usize::from(r)];
                            let max_hand_z =
                                def_snap.physical.standing_reach_cm * 0.01 + dp.z_m + 0.25;
                            let mut best_jump: Option<(f64, [f64; 3])> = None;
                            for ratio in [0.35_f64, 0.58, 0.78] {
                                let cand_frac = (cur_frac + rem_frac * ratio).min(0.88);
                                let pt = crate::physics::pass::position_at(
                                    pass.pass_kind,
                                    pass.start_pos_m,
                                    pass.target_pos_m,
                                    cand_frac,
                                    duration_s,
                                );
                                if pt[2] < 0.65 || pt[2] > max_hand_z {
                                    continue;
                                }
                                let dist = libm::hypot(pt[0] - px, pt[1] - py);
                                let time_until = (cand_frac - cur_frac) * duration_s;
                                if dist <= 2.15
                                    && dist / max_spd <= time_until + 0.08
                                    && crate::physics::pass::facing_cos((px, py), dp.facing_rad, pt)
                                        >= 0.20
                                    && best_jump.is_none_or(|(bd, _)| dist < bd)
                                {
                                    best_jump = Some((dist, pt));
                                }
                            }
                            if let Some((_, jump_pt)) = best_jump {
                                let (jx, jy) = bounds.clamp(jump_pt[0], jump_pt[1]);
                                return DefenseKinematicTarget::new(
                                    jx,
                                    jy,
                                    None,
                                    1.0,
                                    true,
                                    debug_flags,
                                );
                            }
                        }
                    }
                }
            }
        }

        // Scheme 3: true 2-3 Zone in frontcourt (guards up top, wings bottom corners, center anchors paint)
        if base_scheme == 3 && in_frontcourt {
            let zone_role = usize::from(coordination.zone_roles[p_pos]);
            let ball_shift_x = (ball_xy.0 - (rim_xy.0 - attack_dir * 6.0)).clamp(-1.4, 1.4) * 0.45;
            let ball_shift_y = (ball_xy.1 * 0.35).clamp(-1.5, 1.5);
            let zone_anchor = match zone_role {
                0 => (
                    rim_xy.0 - attack_dir * 5.7 + ball_shift_x,
                    2.35 + ball_shift_y,
                ),
                1 => (
                    rim_xy.0 - attack_dir * 5.7 + ball_shift_x,
                    -2.35 + ball_shift_y,
                ),
                2 => (
                    rim_xy.0 - attack_dir * 2.8 + ball_shift_x * 0.4,
                    3.25 + (ball_xy.1 * 0.38).clamp(-1.0, 1.8),
                ),
                3 => (
                    rim_xy.0 - attack_dir * 2.8 + ball_shift_x * 0.4,
                    -3.25 + (ball_xy.1 * 0.38).clamp(-1.8, 1.0),
                ),
                _ => (
                    rim_xy.0 - attack_dir * 1.95,
                    (ball_xy.1 * 0.28).clamp(-1.35, 1.35),
                ),
            };
            let radius = self.teams[def_idx].players[usize::from(r) % 15]
                .physical
                .collision_radius_m();
            if self.ruleset.clocks.defensive_3sec_enabled
                && self.state.players[r as usize].paint_timer_ds >= 10
                && self
                    .geom
                    .footprint_intersects_paint(px, py, attack_dir, 1.2192, radius)
            {
                let ft_line = self.geom.half_length_m - self.geom.paint_length_m;
                let lane_edge = self.geom.paint_width_m * 0.5;
                let margin = radius + 0.35;
                let exit_x = (attack_dir * (ft_line - margin), py);
                let exit_side = match zone_role {
                    0 | 2 => 1.0,
                    1 | 3 => -1.0,
                    _ if py < 0.0 || (py == 0.0 && ball_xy.1 < 0.0) => -1.0,
                    _ => 1.0,
                };
                let exit_y = (px, exit_side * (lane_edge + margin));
                let exit = if zone_role < 2
                    || (zone_role == 4 && (px - exit_x.0).abs() <= (py - exit_y.1).abs())
                {
                    exit_x
                } else {
                    exit_y
                };
                let (x, y) = bounds.clamp(exit.0, exit.1);
                return DefenseKinematicTarget::new(x, y, None, 0.94, false, debug_flags);
            }
            let (zx, zy) = bounds.clamp(zone_anchor.0, zone_anchor.1);
            let dist_ball_zone = libm::hypot(ball_xy.0 - zx, ball_xy.1 - zy);
            if zone_role < 4 && dist_ball_zone < 3.55 {
                let vx = rim_xy.0 - ball_xy.0;
                let vy = rim_xy.1 - ball_xy.1;
                let vn = libm::hypot(vx, vy).max(0.4);
                let cushion = 1.28_f64.min(vn * 0.7);
                let (cx, cy) = bounds.clamp(
                    ball_xy.0 + (vx / vn) * cushion,
                    ball_xy.1 + (vy / vn) * cushion,
                );
                return DefenseKinematicTarget::new(cx, cy, None, 0.92, true, debug_flags);
            }
            return DefenseKinematicTarget::new(zx, zy, None, 0.78, false, debug_flags);
        }

        let is_screener_def = active_screener_pos.is_some_and(|sp| opp_pos == sp);
        let screen_active = in_frontcourt && active_screener_pos.is_some();

        // The configured second defender is a live trap assignment. Place the
        // helper at the ball-handler's opposite hip; do not mutate matchups.
        if coordination.double_team_def_pos == Some(p_pos) {
            debug_flags |= 1 << 6;
            let side = if ball_xy.1 >= 0.0 { -1.0 } else { 1.0 };
            let (tx, ty) = bounds.clamp(ball_xy.0 + attack_dir * 0.45, ball_xy.1 + side * 0.55);
            return DefenseKinematicTarget::new(
                tx,
                ty,
                Some(PlayerActionState::DefSlide),
                0.92,
                true,
                debug_flags,
            );
        }

        let blitz_engaged = screen_active
            && (active_pnr_cov == PnrCoverageKind::Blitz || base_scheme == 2)
            && is_screener_def;

        let xout_ball_live = !matches!(
            self.state.ball.ball_state,
            BallState::ShotFlight | BallState::Loose | BallState::Dead
        ) && !(self.state.ball.ball_state == BallState::PassFlight
            && self.state.ball.pass_ctx.is_some_and(|pass| {
                let tgt_rim_d = self.geom.dist_to_rim(
                    pass.target_pos_m[0],
                    pass.target_pos_m[1],
                    attack_dir,
                );
                tgt_rim_d <= 5.6 || pass.target_pos_m[1].abs() <= 3.0
            }));
        let xout_rotator_arrived = matches!(self.state.ball.ball_state, BallState::Held | BallState::Dribble)
            && libm::hypot(px - ball_xy.0, py - ball_xy.1) <= 1.15;
        let active_xout = in_frontcourt
            && xout_ball_live
            && !xout_rotator_arrived
            && self.state.xout_timer_ds[def_idx] > 0
            && self.state.xout_rotator_slot[def_idx] == CourtSlot::from_team_pos(def_idx, p_pos);
        // Select the actual paint/help defender closest to the rotator's vacated matchup
        // (never bind to dynamic `low_man_def_pos`, which flips across `y = 0`).
        let xout_rot_pos = if in_frontcourt
            && xout_ball_live
            && self.state.xout_timer_ds[def_idx] > 0
            && !active_xout
            && !is_on_ball_def
        {
            self.state.xout_rotator_slot[def_idx]
                .filter(|slot| slot.team_index() == def_idx)
                .map(|slot| slot.lineup_pos())
                .filter(|&rot_pos| {
                    let rot_opp =
                        (self.state.defense_plans[def_idx].matchups()[rot_pos] as usize).min(4);
                    let rot_opp_r = self.state.team_states[off_idx].active_lineup_slots[rot_opp];
                    if rot_opp_r == ROSTER_IDX_NONE {
                        return false;
                    }
                    let rx_m = self.state.players[usize::from(rot_opp_r)].x_m;
                    let ry_m = self.state.players[usize::from(rot_opp_r)].y_m;
                    let mut best_dp: Option<usize> = None;
                    let mut best_d = 9.5_f64;
                    for dp in 0..5 {
                        if dp == rot_pos {
                            continue;
                        }
                        let dp_opp =
                            (self.state.defense_plans[def_idx].matchups()[dp] as usize).min(4);
                        if dp_opp == handler_pos_idx {
                            continue;
                        }
                        let dr = self.state.team_states[def_idx].active_lineup_slots[dp];
                        let dp_opp_r = self.state.team_states[off_idx].active_lineup_slots[dp_opp];
                        if dr == ROSTER_IDX_NONE || dp_opp_r == ROSTER_IDX_NONE {
                            continue;
                        }
                        let d_pl = &self.state.players[usize::from(dr)];
                        let o_pl = &self.state.players[usize::from(dp_opp_r)];
                        let d_rim = libm::hypot(d_pl.x_m - rim_xy.0, d_pl.y_m - rim_xy.1);
                        let d_own = libm::hypot(d_pl.x_m - o_pl.x_m, d_pl.y_m - o_pl.y_m);
                        if d_rim <= 4.8 && d_own >= 1.85 {
                            let d_rot_opp = libm::hypot(d_pl.x_m - rx_m, d_pl.y_m - ry_m);
                            if d_rot_opp < best_d {
                                best_d = d_rot_opp;
                                best_dp = Some(dp);
                            }
                        }
                    }
                    best_dp == Some(p_pos)
                })
        } else {
            None
        };

        if active_xout {
            debug_flags |= 1 << 4;
            // Track live pass target during flight or current ball handler after catch (not hardcoded corner).
            let closeout_anchor = if let Some(pass) = self.state.ball.pass_ctx {
                (pass.target_pos_m[0], pass.target_pos_m[1])
            } else {
                ball_xy
            };
            let vx = rim_xy.0 - closeout_anchor.0;
            let vy = rim_xy.1 - closeout_anchor.1;
            let vn = libm::hypot(vx, vy).max(0.4);
            let step = 0.90_f64.min(vn * 0.65);
            let (cx, cy) = bounds.clamp(
                closeout_anchor.0 + (vx / vn) * step,
                closeout_anchor.1 + (vy / vn) * step,
            );
            return DefenseKinematicTarget::new(
                cx,
                cy,
                Some(PlayerActionState::Closeout),
                0.98,
                false,
                debug_flags,
            );
        }

        // Compute base man-to-man / PnR / X-Out coverage assignment target
        let (mut tx, mut ty, mut spd_scale, on_ball_flag) = if let Some(rot_pos) = xout_rot_pos {
            // Real X-Out cross-rotation: former Low-Man rotates out to cover the rotator's vacated wing matchup.
            debug_flags |= 1 << 4;
            let rot_opp = (self.state.defense_plans[def_idx].matchups()[rot_pos] as usize).min(4);
            let rot_opp_r = self.state.team_states[off_idx].active_lineup_slots[rot_opp];
            if rot_opp_r != ROSTER_IDX_NONE {
                let rx_m = self.state.players[usize::from(rot_opp_r)].x_m;
                let ry_m = self.state.players[usize::from(rot_opp_r)].y_m;
                let vx = rim_xy.0 - rx_m;
                let vy = rim_xy.1 - ry_m;
                let vn = libm::hypot(vx, vy).max(0.4);
                let step = 1.05_f64.min(vn * 0.65);
                let (cx, cy) = bounds.clamp(rx_m + (vx / vn) * step, ry_m + (vy / vn) * step);
                (cx, cy, 0.94, false)
            } else {
                (rim_xy.0 - attack_dir * 3.0, ball_xy.1 * 0.5, 0.90, false)
            }
        } else if is_on_ball_def {
            let vx = rim_xy.0 - ball_xy.0;
            let vy = rim_xy.1 - ball_xy.1;
            let vn = libm::hypot(vx, vy).max(0.4);
            let intent_under = matches!(
                self.state.players[usize::from(r)].decision_clock.active_intent,
                crate::decision::PlayerIntent::Defense(
                    crate::decision::DefensiveIntent::GoUnderScreen
                )
            );
            let handler_weak_3pt = {
                let hr = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
                if hr != ROSTER_IDX_NONE {
                    let h_rank = (hr as usize).saturating_sub(off_idx * 15);
                    self.teams[off_idx]
                        .players
                        .get(h_rank)
                        .is_some_and(|pl| pl.attributes[AttrIdx::ThreePoint] < 72)
                } else {
                    false
                }
            };
            let go_under_cushion =
                intent_under || (active_pnr_cov == PnrCoverageKind::Drop && handler_weak_3pt);
            let base_cushion: f64 = if screen_active && go_under_cushion {
                2.15
            } else {
                1.08
            };
            let cushion = base_cushion.min(vn * 0.68);
            let bx = ball_xy.0 + (vx / vn) * cushion;
            let mut by = ball_xy.1 + (vy / vn) * cushion;
            if screen_active && active_pnr_cov == PnrCoverageKind::Ice {
                // Push handler away from middle screen toward sideline
                by += ball_xy.1.signum() * 0.55;
            }
            (bx, by, 1.0, true)
        } else if blitz_engaged {
            debug_flags |= 1 << 6;
            // Trap ball-handler on blitz angle opposite on-ball defender
            let trap_y = ball_xy.1 - ball_xy.1.signum() * 0.85;
            (ball_xy.0 + attack_dir * 0.55, trap_y, 0.98, true)
        } else if screen_active && is_screener_def {
            let my = if opp_r != ROSTER_IDX_NONE {
                self.state.players[opp_r as usize].y_m
            } else {
                ball_xy.1
            };
            let screener_rolling_out = opp_r != ROSTER_IDX_NONE
                && self.state.players[usize::from(opp_r)].action_state
                    != PlayerActionState::SetScreen
                && active_screen_xy.is_none_or(|s_xy| {
                    let sp = &self.state.players[usize::from(opp_r)];
                    libm::hypot(sp.x_m - s_xy.0, sp.y_m - s_xy.1) > 0.85
                });
            let handler_past_screen =
                active_screen_xy.is_some_and(|s_xy| (ball_xy.0 - s_xy.0) * attack_dir > 0.75);
            let ball_in_flight = self.state.ball.ball_state != BallState::Held;
            let show_window_open = !screener_rolling_out
                && !handler_past_screen
                && !ball_in_flight
                && self.state.play_screen_contact_ds[off_idx] <= 8;
            match active_pnr_cov {
                PnrCoverageKind::HighShowAndRecover if show_window_open => {
                    let show_side = if let Some(s_xy) = active_screen_xy {
                        crate::tactics::choose_screen_rub_sign(
                            ball_xy,
                            s_xy,
                            self.geom.half_width_m,
                        )
                    } else if ball_xy.1 >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    (
                        ball_xy.0 + attack_dir * 0.30,
                        ball_xy.1 + show_side * 0.82,
                        0.95,
                        false,
                    )
                }
                PnrCoverageKind::HighShowAndRecover => {
                    // Recover phase after show window: sprint back toward the rolling screener on rim line.
                    let (sx, sy) = if opp_r != ROSTER_IDX_NONE {
                        (
                            self.state.players[opp_r as usize].x_m,
                            self.state.players[opp_r as usize].y_m,
                        )
                    } else {
                        (rim_xy.0 - attack_dir * 3.0, my * 0.55)
                    };
                    (
                        sx * 0.65 + (rim_xy.0 - attack_dir * 1.8) * 0.35,
                        sy * 0.70,
                        0.96,
                        false,
                    )
                }
                PnrCoverageKind::Ice => (
                    (ball_xy.0 + attack_dir * 1.65).clamp(
                        -self.geom.half_length_m + 1.5,
                        self.geom.half_length_m - 1.5,
                    ),
                    (ball_xy.1 * 0.55).clamp(-2.5, 2.5),
                    0.86,
                    false,
                ),
                PnrCoverageKind::Switch => {
                    let (sx, sy) = if opp_r != ROSTER_IDX_NONE {
                        (
                            self.state.players[opp_r as usize].x_m,
                            self.state.players[opp_r as usize].y_m,
                        )
                    } else {
                        ball_xy
                    };
                    let mid_x = sx * 0.65 + ball_xy.0 * 0.35;
                    let mid_y = sy * 0.65 + ball_xy.1 * 0.35;
                    let to_rim_x = rim_xy.0 - mid_x;
                    let to_rim_y = rim_xy.1 - mid_y;
                    let to_rim_n = libm::hypot(to_rim_x, to_rim_y).max(0.25);
                    (
                        (mid_x + (to_rim_x / to_rim_n) * 0.40).clamp(
                            -self.geom.half_length_m + 1.5,
                            self.geom.half_length_m - 1.5,
                        ),
                        (mid_y + (to_rim_y / to_rim_n) * 0.40)
                            .clamp(-self.geom.half_width_m + 0.8, self.geom.half_width_m - 0.8),
                        0.92,
                        false,
                    )
                }
                PnrCoverageKind::Drop => (
                    rim_xy.0 - attack_dir * 3.50,
                    (ball_xy.1 * 0.42).clamp(-1.75, 1.75),
                    0.86,
                    false,
                ),
                _ => (
                    (rim_xy.0 - attack_dir * 3.4).clamp(
                        -self.geom.half_length_m + 1.5,
                        self.geom.half_length_m - 1.5,
                    ),
                    my * 0.65,
                    0.84,
                    false,
                ),
            }
        } else if opp_r != ROSTER_IDX_NONE {
            let mx = self.state.players[opp_r as usize].x_m;
            let my = self.state.players[opp_r as usize].y_m;
            let opp_rank = (opp_r as usize).saturating_sub(off_idx * 15);
            if let Some(opp_snap) = self.teams[off_idx].players.get(opp_rank) {
                // Off-ball screen navigation (Top-lock / Under / Trail)
                if in_frontcourt {
                    if let Some(screen) = active_offball_screen
                        .iter()
                        .find(|screen| screen.cutter_pos == opp_pos)
                    {
                        let s_xy = screen.screener_xy;
                        if opp_snap.attributes[AttrIdx::ThreePoint] >= 84
                            && opp_snap.attributes[AttrIdx::OffBallMovement] >= 78
                        {
                            // Top-lock elite off-ball mover above ball-side shoulder
                            let vb_x = ball_xy.0 - mx;
                            let vb_y = ball_xy.1 - my;
                            let vn = libm::hypot(vb_x, vb_y).max(0.2);
                            let (cx, cy) =
                                bounds.clamp(mx + (vb_x / vn) * 0.85, my + (vb_y / vn) * 0.85);
                            return DefenseKinematicTarget::new(
                                cx,
                                cy,
                                None,
                                0.90,
                                false,
                                debug_flags,
                            );
                        } else if opp_snap.attributes[AttrIdx::ThreePoint] < 75 {
                            // Go Under weak shooter toward inside of screen
                            let (cx, cy) = bounds.clamp(s_xy.0 + attack_dir * 0.55, s_xy.1 * 0.65);
                            return DefenseKinematicTarget::new(
                                cx,
                                cy,
                                None,
                                0.80,
                                false,
                                debug_flags,
                            );
                        }
                    }
                }

                let ball_dist_rim = libm::hypot(rim_xy.0 - ball_xy.0, rim_xy.1 - ball_xy.1);
                let paint_rim_threat =
                    ball_dist_rim <= 4.25 && (ball_xy.0 - rim_xy.0) * attack_dir <= 0.8;
                let roller_rim_threat = active_screener_pos.is_some_and(|sp| {
                    let sr = self.state.team_states[off_idx].active_lineup_slots[sp];
                    sr != ROSTER_IDX_NONE && {
                        let rp = &self.state.players[usize::from(sr)];
                        libm::hypot(rim_xy.0 - rp.x_m, rim_xy.1 - rp.y_m) <= 4.4
                    }
                });
                // Low-Man Tag roller & paint protection during active drive / Blitz / paint rim threat / roller dive
                if in_frontcourt
                    && low_man_def_pos == Some(p_pos)
                    && (handler_is_driving
                        || paint_rim_threat
                        || roller_rim_threat
                        || (screen_active
                            && matches!(
                                active_pnr_cov,
                                PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover
                            )))
                {
                    let roller_tag_xy = active_screener_pos.and_then(|sp| {
                        let sr = self.state.team_states[off_idx].active_lineup_slots[sp];
                        let roller_xy = if sr != ROSTER_IDX_NONE {
                            (
                                self.state.players[sr as usize].x_m,
                                self.state.players[sr as usize].y_m,
                            )
                        } else {
                            (rim_xy.0 - attack_dir * 2.1, -ball_xy.1.signum() * 1.1)
                        };
                        let roller_dist_rim =
                            libm::hypot(rim_xy.0 - roller_xy.0, rim_xy.1 - roller_xy.1);
                        // When the ball is already threatening the paint, only prioritize
                        // tagging the roller over direct rim help if the roller is also
                        // diving near the rim (not popping out to the perimeter).
                        (!paint_rim_threat || roller_dist_rim <= 4.2).then_some(roller_xy)
                    });
                    let (tx_lm, ty_lm, lm_act, lm_spd) = if let Some(roller_xy) = roller_tag_xy {
                        let (cx, cy) = bounds.clamp(
                            roller_xy.0 * 0.55 + (rim_xy.0 - attack_dir * 1.35) * 0.45,
                            roller_xy.1 * 0.50,
                        );
                        (cx, cy, None, 0.92)
                    } else if paint_rim_threat {
                        // Help directly onto the rim-to-ball protect line; sprint when late.
                        let (cx, cy) = bounds.clamp(
                            ball_xy.0 * 0.25 + (rim_xy.0 - attack_dir * 1.15) * 0.75,
                            ball_xy.1 * 0.35,
                        );
                        let attacker_tta = (ball_dist_rim - 1.2).max(0.2) / 5.5;
                        let def_top_speed = self.teams[def_idx].players[(r as usize) % 15]
                            .attributes[AttrIdx::TopSpeed];
                        let def_spd = 4.6 + (f64::from(def_top_speed) / 99.0) * 2.4;
                        let helper_tta = libm::hypot(cx - px, cy - py) / def_spd.max(2.5);
                        if helper_tta > attacker_tta - 0.15 {
                            (cx, cy, Some(PlayerActionState::Sprint), 0.98)
                        } else {
                            (cx, cy, None, 0.92)
                        }
                    } else {
                        let roller_xy = (rim_xy.0 - attack_dir * 2.1, -ball_xy.1.signum() * 1.1);
                        let (cx, cy) = bounds.clamp(
                            roller_xy.0 * 0.55 + (rim_xy.0 - attack_dir * 1.35) * 0.45,
                            roller_xy.1 * 0.50,
                        );
                        (cx, cy, None, 0.92)
                    };
                    debug_flags |= 1 << 3;
                    return DefenseKinematicTarget::new(
                        tx_lm,
                        ty_lm,
                        lm_act,
                        lm_spd,
                        false,
                        debug_flags,
                    );
                }
                let pen_t = ((7.0 - ball_dist_rim) / 4.2).clamp(0.0, 1.0);
                let gp_shrink = gp_opt.map_or(55, |g| g.help_shrink_level) as f64;
                let mut help_shrink =
                    (gp_shrink * 0.48 + pen_t * (gp_shrink * 0.68)).clamp(14.0, 92.0);
                // Team-wide sag-off threshold plus optional per-opponent target.
                if opp_snap.attributes[AttrIdx::ThreePoint]
                    < self.teams[def_idx].tactics.sag_off_3pt_threshold
                {
                    debug_flags |= 1 << 5;
                    help_shrink = help_shrink.max(76.0);
                }
                if coordination.per_opp_sag_target == Some(opp_pos) {
                    debug_flags |= 1 << 5;
                    help_shrink = help_shrink.max(
                        (72.0 + 20.0 * coordination.per_opp_sag_strength.clamp(0.0, 1.0)).min(92.0),
                    );
                }
                if screen_active
                    && (active_pnr_cov == PnrCoverageKind::Blitz || base_scheme == 2)
                    && low_man_def_pos == Some(p_pos)
                {
                    help_shrink = help_shrink.max(82.0);
                }
                let is_second_help = coordination.second_help_def_pos == Some(p_pos)
                    && gp_shrink >= 35.0
                    && (paint_rim_threat || handler_is_driving || roller_rim_threat);
                // Layer-2 weak-side Sink / Split-Two: scaled by team `help_shrink_level` (`gp_shrink`)
                // so stay-home teams (`gp_shrink < 35`) preserve tight shooter attachment.
                if is_second_help {
                    let sink_t = ((gp_shrink - 35.0) / 55.0).clamp(0.0, 1.0);
                    if let Some(lm_pos) = low_man_def_pos {
                        let lm_opp =
                            (self.state.defense_plans[def_idx].matchups()[lm_pos] as usize).min(4);
                        let lm_opp_r = self.state.team_states[off_idx].active_lineup_slots[lm_opp];
                        if lm_opp_r != ROSTER_IDX_NONE && lm_opp != opp_pos {
                            let vx_vac = self.state.players[usize::from(lm_opp_r)].x_m;
                            let vy_vac = self.state.players[usize::from(lm_opp_r)].y_m;
                            let mid_x = 0.52 * mx + 0.48 * vx_vac;
                            let mid_y = 0.52 * my + 0.48 * vy_vac;
                            let split_x = 0.86 * mid_x + 0.14 * rim_xy.0;
                            let split_y = 0.86 * mid_y + 0.14 * rim_xy.1;
                            let alpha = 0.25 + 0.75 * sink_t;
                            let sink_x = mx + alpha * (split_x - mx);
                            let sink_y = my + alpha * (split_y - my);
                            let (cx, cy) = bounds.clamp(sink_x, sink_y);
                            return DefenseKinematicTarget::new(
                                cx,
                                cy,
                                None,
                                0.88,
                                false,
                                debug_flags,
                            );
                        }
                    }
                    help_shrink = help_shrink.max(45.0 + 35.0 * sink_t);
                }
                let (_, _, help_xy) = compute_help_triangle(
                    HelpTriangleInput {
                        ball_xy,
                        on_def_xy: on_ball_def_xy,
                        rim_xy,
                        weak_man_xy: (mx, my),
                        ball_vel_xy: ball_vel,
                        help_shrink_level: help_shrink.round() as u8,
                        weak_shooter_three: opp_snap.attributes[AttrIdx::ThreePoint],
                        weak_shooter_catch: opp_snap.attributes[AttrIdx::CatchAndShoot],
                    },
                    &self.geom,
                    &self.tunables,
                );
                (
                    help_xy.0,
                    help_xy.1,
                    if is_second_help {
                        0.88
                    } else if paint_rim_threat {
                        0.86
                    } else {
                        0.78
                    },
                    false,
                )
            } else {
                (mx, my, 0.78, false)
            }
        } else {
            (rim_xy.0 - attack_dir * 2.2, 0.0, 0.72, false)
        };

        // Screen navigation drag & physical avoidance (`NavScreen`) when not switched onto screener.
        // Explicitly separates Over (perimeter arc + angle-quality drag) vs Under (shorter rim-side path).
        let mut desired_action = None;
        if let Some((sx, sy)) = active_screen_xy {
            if !is_screener_def
                && !blitz_engaged
                && active_pnr_cov != PnrCoverageKind::Switch
                && libm::hypot(sx - px, sy - py) < 2.1
                && Self::point_to_segment_dist(sx, sy, px, py, tx, ty) < 1.08
            {
                let dx = tx - px;
                let dy = ty - py;
                let dn = libm::hypot(dx, dy).max(0.1);
                let rx = -dy / dn;
                let ry = dx / dn;
                let alt_a = (px + rx * 1.15, py + ry * 1.15);
                let alt_b = (px - rx * 1.15, py - ry * 1.15);
                let rim_da = libm::hypot(alt_a.0 - rim_xy.0, alt_a.1 - rim_xy.1);
                let rim_db = libm::hypot(alt_b.0 - rim_xy.0, alt_b.1 - rim_xy.1);
                let (alt_over, alt_under) = if rim_da >= rim_db {
                    (alt_a, alt_b)
                } else {
                    (alt_b, alt_a)
                };
                let intent_under = matches!(
                    self.state.players[usize::from(r)].decision_clock.active_intent,
                    crate::decision::PlayerIntent::Defense(
                        crate::decision::DefensiveIntent::GoUnderScreen
                    )
                );
                let handler_weak_3pt = {
                    let hr = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
                    if hr != ROSTER_IDX_NONE {
                        let h_rank = (hr as usize).saturating_sub(off_idx * 15);
                        self.teams[off_idx]
                            .players
                            .get(h_rank)
                            .is_some_and(|pl| pl.attributes[AttrIdx::ThreePoint] < 72)
                    } else {
                        false
                    }
                };
                let go_under =
                    intent_under || (active_pnr_cov == PnrCoverageKind::Drop && handler_weak_3pt);
                if go_under {
                    tx = alt_under.0;
                    ty = alt_under.1;
                    spd_scale *= 0.86;
                } else {
                    let scr_facing = active_screener_pos
                        .map(|sp| self.state.team_states[off_idx].active_lineup_slots[sp])
                        .filter(|&sr| sr != ROSTER_IDX_NONE)
                        .map_or(0.0, |sr| self.state.players[usize::from(sr)].facing_rad);
                    let rub_sign = crate::tactics::choose_screen_rub_sign(
                        ball_xy,
                        (sx, sy),
                        self.geom.half_width_m,
                    );
                    let scr_geom = crate::tactics::compute_ball_screen_geometry(
                        ball_xy,
                        (sx, sy),
                        scr_facing,
                        (px, py),
                        rim_xy,
                        rub_sign,
                    );
                    tx = alt_over.0;
                    ty = alt_over.1;
                    spd_scale *= (0.78 - 0.26 * scr_geom.angle_quality).clamp(0.48, 0.84);
                }
                desired_action = Some(PlayerActionState::NavScreen);
            }
        }

        if active_xout {
            desired_action = Some(PlayerActionState::Closeout);
        }

        // The defensive-three-second tap-out is applied uniformly by `paint_tap_out_override`
        // at the call site, so it also covers the early-return branches above.
        let (cx, cy) = bounds.clamp(tx, ty);
        DefenseKinematicTarget::new(cx, cy, desired_action, spd_scale, on_ball_flag, debug_flags)
    }
}

#[cfg(test)]
mod defensive_tap_out_tests {
    use super::SimulationEngine;
    const LANE_EXTEND: f64 = SimulationEngine::DEF_3S_LANE_EXTEND_M;
    const MARGIN: f64 = SimulationEngine::DEF_3S_EXIT_MARGIN_M;

    const HALF_LENGTH: f64 = 14.3256;
    const PAINT_LENGTH: f64 = 5.7912;
    const PAINT_WIDTH: f64 = 4.8768;
    const RADIUS: f64 = 0.27;

    /// Mirror of `CourtGeometry::footprint_intersects_paint` for the lane the +x offence attacks.
    fn footprint_in_lane(x: f64, y: f64, extend_m: f64) -> bool {
        let forward = x;
        let closest_x = forward.clamp(HALF_LENGTH - PAINT_LENGTH, HALF_LENGTH + extend_m);
        let closest_y = y.clamp(-PAINT_WIDTH * 0.5, PAINT_WIDTH * 0.5);
        let dx = closest_x - forward;
        let dy = closest_y - y;
        dx * dx + dy * dy <= RADIUS * RADIUS
    }

    #[test]
    fn crossing_the_lane_at_speed_exits_on_the_momentum_side() {
        // Diagnosed failure: the help target's y was negative while the big was crossing the lane
        // toward +y at 3.8 m/s; the old rule sent him back and he was called.
        // Deep in the lane (11.5 m) the +y edge, 3.3 m away with the momentum, is nearer than the
        // line 3.8 m back, so the defender continues to the edge he is already moving toward.
        let (ex, ey) = SimulationEngine::tap_out_exit_target(
            (11.5, -0.01),
            3.79,
            RADIUS,
            1.0,
            HALF_LENGTH,
            (PAINT_LENGTH, PAINT_WIDTH),
        );
        assert!(
            ey > 0.0,
            "exit must be on the +y side of the momentum, got {ey}"
        );
        assert!((ex - 11.5).abs() < 1.0e-9, "the lane-edge exit keeps x");
        assert!(!footprint_in_lane(ex, ey, LANE_EXTEND));
        // The same crossing closer to the line takes the line exit (2.2 m back) instead: the nearer
        // exit always wins, and it is never the far side of the lane.
        let (ex, ey) = SimulationEngine::tap_out_exit_target(
            (9.88, -0.01),
            3.79,
            RADIUS,
            1.0,
            HALF_LENGTH,
            (PAINT_LENGTH, PAINT_WIDTH),
        );
        assert!(ex < HALF_LENGTH - PAINT_LENGTH && (ey + 0.01).abs() < 1.0e-9);
        assert!(!footprint_in_lane(ex, ey, LANE_EXTEND));
    }

    #[test]
    fn a_slow_defender_near_the_line_steps_back_behind_it() {
        let (ex, ey) = SimulationEngine::tap_out_exit_target(
            (8.9, -0.4),
            0.1,
            RADIUS,
            1.0,
            HALF_LENGTH,
            (PAINT_LENGTH, PAINT_WIDTH),
        );
        let ft_line = HALF_LENGTH - PAINT_LENGTH;
        assert!(
            ex < ft_line,
            "expected the free-throw-line exit, got x={ex}"
        );
        assert!((ey - (-0.4)).abs() < 1.0e-9);
        assert!(!footprint_in_lane(ex, ey, LANE_EXTEND));
        // The exit clears the lane footprint by at least the margin once the radius is accounted for.
        assert!(ft_line - ex >= RADIUS + MARGIN - 1.0e-9);
    }

    #[test]
    fn lane_edge_exit_clears_the_lane_by_the_margin() {
        let (ex, ey) = SimulationEngine::tap_out_exit_target(
            (11.5, 1.2),
            0.0,
            RADIUS,
            1.0,
            HALF_LENGTH,
            (PAINT_LENGTH, PAINT_WIDTH),
        );
        // Deep in the lane the nearest exit is the +y lane edge (1.2 -> 3.31) not the line (2.8 m back).
        assert!(ey > 0.0 && (ex - 11.5).abs() < 1.0e-9);
        assert!(ey - PAINT_WIDTH * 0.5 >= RADIUS + MARGIN - 1.0e-9);
        assert!(!footprint_in_lane(ex, ey, LANE_EXTEND));
    }

    #[test]
    fn the_away_end_mirrors_the_exit() {
        let (ex, _) = SimulationEngine::tap_out_exit_target(
            (-8.9, -0.4),
            0.1,
            RADIUS,
            -1.0,
            HALF_LENGTH,
            (PAINT_LENGTH, PAINT_WIDTH),
        );
        assert!(
            ex > -(HALF_LENGTH - PAINT_LENGTH),
            "mirrored line exit, got x={ex}"
        );
    }
}
