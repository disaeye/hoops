// 轮换模块：换人执行、犯满或驱逐后的强制补位与 Stage 2 教练轮换。

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::decision::{DecisionKind, LegalAction};
use crate::execution_hooks::{
    self, ReplacementObservation, RotationObservation, RotationPlan, RotationPlayer, Substitution,
};
use crate::rotation::{
    is_mandatory_out, is_player_eligible_for_sub_in, plan_ai_substitutions, upcoming_offense_side,
    update_clutch_coaching_flags, ClutchCoachingContext, SubstitutionPlanContext,
};
use crate::rules::{inbound_window_permissions, is_team_in_bonus, validate_substitution};
use crate::{enums::*, events::*};

use crate::engine::SimulationEngine;

const MAX_BENCH_OPTIONS_PER_ON_COURT_PLAYER: usize = 3;

struct SubstitutionCandidate {
    action: LegalAction,
    plan: RotationPlan,
}

impl SimulationEngine {
    pub fn apply_substitution(&mut self, side: CommandSide, out_r: u8, in_r: u8, tier: u8) {
        let team_idx = match side.team_index() {
            Some(i) => i,
            None => return,
        };
        let slot_pos = match self.state.players[out_r as usize].on_court_slot {
            Some(s) => s,
            None => return,
        };
        let lineup_idx = (slot_pos as usize) % 5;
        let out_time = self.state.players[out_r as usize].court_time_live_ds;
        let out_x = self.state.players[out_r as usize].x_m;
        let out_y = self.state.players[out_r as usize].y_m;

        let p1_forced = self.state.players[out_r as usize].ejected
            || self.state.players[out_r as usize].locked_out_for_game
            || self.state.players[out_r as usize].foul_out_seq.is_some()
            || !matches!(
                self.state.players[out_r as usize].injury_state,
                PlayerInjuryState::Healthy
            );

        self.state.players[out_r as usize].on_court_slot = None;
        self.state.players[out_r as usize].stint_lock_remaining_live_ticks = 0;

        let (spawn_x, spawn_y) = if matches!(
            self.state.game_phase,
            GamePhase::Timeout
                | GamePhase::PeriodBreak
                | GamePhase::InboundSetup
                | GamePhase::FreeThrows
                | GamePhase::WhistlePendingCommit
        ) {
            self.bench_spot_xy(team_idx, lineup_idx)
        } else {
            (out_x, out_y)
        };
        self.state.players[in_r as usize].on_court_slot = Some(slot_pos);
        self.state.players[in_r as usize].x_m = spawn_x;
        self.state.players[in_r as usize].y_m = spawn_y;
        self.state.players[in_r as usize].vx_m_s = 0.0;
        self.state.players[in_r as usize].vy_m_s = 0.0;
        self.state.players[in_r as usize].facing_rad = libm::atan2(-spawn_y, -spawn_x);
        self.state.players[in_r as usize].stint_lock_remaining_live_ticks =
            self.tunables.coach.rotation_p0_stint_lock_live_ticks;

        if self.ruleset.roster.fiba_sub_clock_run_reentry_rule {
            if !p1_forced {
                self.state.players[out_r as usize].fiba_sub_reentry_lock =
                    FibaSubReentryLock::SubbedOutCannotReenter;
            }
            self.state.players[in_r as usize].fiba_sub_reentry_lock =
                FibaSubReentryLock::SubbedInCannotLeave;
        }

        let team = &mut self.state.team_states[team_idx];
        team.active_lineup_slots[lineup_idx] = in_r;
        team.on_court_chemistry = (team.on_court_chemistry - 0.10).max(0.55);
        self.state.slot_contact_timer_ds[usize::from(slot_pos)] = 0;
        // 被锁定对位的任一球员下场即解除对应球队的手动对位锁
        for plan in &mut self.state.defense_plans {
            plan.release_matchup_lock_for_player(out_r);
        }

        if self.ruleset.challenges.mode == 2 {
            if let Some(ref mut inb) = self.state.inbound_context {
                if inb.post_made_fg && !inb.inbound_ball_at_disposal && side == inb.side {
                    // FIBA OBRI 18/19-4(b): non-scorer L2M sub unlocks BOTH teams for sub & timeout!
                    inb.allow_both_sides_advance = true;
                }
            }
        }

        self.assign_team_matchups_for_defense(team_idx);
        self.assign_team_matchups_for_defense(1 - team_idx);
        self.refresh_coach_intents();
        self.push_event(GameRecordEventPayload::SubstitutionApplied {
            team_side: team_idx as u8,
            out_roster_idx: out_r,
            in_roster_idx: in_r,
            sub_priority_tier: tier,
            out_player_cum_court_time_ds: out_time,
        });
    }

    pub(in crate::engine) fn replace_disqualified_player(
        &mut self,
        side: CommandSide,
        out_r: u8,
    ) -> Option<u8> {
        let team_idx = side.team_index().unwrap();
        let on_court = self.state.team_states[team_idx]
            .active_lineup_slots
            .iter()
            .filter(|&&r| r != ROSTER_IDX_NONE)
            .count();
        let offset = team_idx * 15;
        let candidates = || {
            (offset..offset + self.teams[team_idx].players.len()).filter(|&r| {
                is_player_eligible_for_sub_in(&self.state.players[r], &self.ruleset, on_court, true)
            })
        };
        let legacy_replacement = || {
            candidates().max_by(|&a, &b| {
                let priority = |r: usize| {
                    let player = &self.state.players[r];
                    (
                        player.fiba_sub_reentry_lock != FibaSubReentryLock::SubbedOutCannotReenter,
                        player.cumulative_stamina,
                        self.teams[team_idx].players[r - offset].functional.scores[0],
                    )
                };
                let a_key = priority(a);
                let b_key = priority(b);
                a_key
                    .0
                    .cmp(&b_key.0)
                    .then(a_key.1.total_cmp(&b_key.1))
                    .then(a_key.2.total_cmp(&b_key.2))
                    .then(b.cmp(&a))
            })
        };
        let policy = self
            .policies
            .at::<execution_hooks::ReplaceDisqualified>(Self::policy_side(team_idx));
        let mut legal = [None; 15];
        let candidate_count = {
            let unlocked = self.ruleset.roster.fiba_sub_clock_run_reentry_rule
                && candidates().any(|r| {
                    self.state.players[r].fiba_sub_reentry_lock
                        != FibaSubReentryLock::SubbedOutCannotReenter
                });
            let mut len = 0;
            for r in candidates().filter(|&r| {
                !unlocked
                    || self.state.players[r].fiba_sub_reentry_lock
                        != FibaSubReentryLock::SubbedOutCannotReenter
            }) {
                legal[len] = Some(Substitution {
                    out: out_r,
                    incoming: r as u8,
                    priority_tier: 0,
                });
                len += 1;
            }
            len
        };
        let mut choices = [Substitution {
            out: out_r,
            incoming: ROSTER_IDX_NONE,
            priority_tier: 0,
        }; 15];
        for (dest, item) in choices.iter_mut().zip(legal.into_iter().flatten()) {
            *dest = item;
        }
        let observation = ReplacementObservation {
            rotation: self.rotation_observation(team_idx, None),
            out: out_r,
        };
        let choices = &choices[..candidate_count];
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            choices,
            &(),
            |_| {
                legacy_replacement().map(|r| Substitution {
                    out: out_r,
                    incoming: r as u8,
                    priority_tier: 0,
                })
            },
            |choice| choices.contains(choice),
        );
        // Mandatory removal cannot be cancelled by a policy. If it abstains or
        // returns an illegal choice, the engine takes the first eligible option.
        let chosen = self
            .accept_policy::<execution_hooks::ReplaceDisqualified>(team_idx, proposed)
            .or_else(|| choices.first().copied())?;
        self.apply_substitution(side, out_r, chosen.incoming, 0);
        Some(chosen.incoming)
    }

    fn rotation_observation(
        &self,
        team_idx: usize,
        upcoming: Option<CommandSide>,
    ) -> RotationObservation {
        let describe = |r: u8| {
            let p = &self.state.players[usize::from(r)];
            RotationPlayer {
                roster: r,
                stamina: p.cumulative_stamina,
                personal_fouls: p.personal_fouls,
                mandatory_out: is_mandatory_out(p),
            }
        };
        RotationObservation {
            team: self.team_policy_observation(team_idx),
            upcoming_offense: upcoming
                .and_then(CommandSide::team_index)
                .map(Self::policy_side),
            on_court: self.state.team_states[team_idx]
                .active_lineup_slots
                .map(|r| (r != ROSTER_IDX_NONE).then(|| describe(r))),
            bench: core::array::from_fn(|rank| {
                let r = (team_idx * 15 + rank) as u8;
                let p = &self.state.players[usize::from(r)];
                (p.is_present && p.on_court_slot.is_none() && !is_mandatory_out(p))
                    .then(|| describe(r))
            }),
        }
    }

    fn valid_voluntary_plan(&self, side: CommandSide, plan: &RotationPlan) -> bool {
        let mut used = [false; 30];
        for sub in plan.iter().flatten() {
            if !(2..=5).contains(&sub.priority_tier)
                || validate_substitution(
                    &self.state,
                    side,
                    sub.out,
                    sub.incoming,
                    &self.ruleset,
                    false,
                )
                .is_err()
            {
                return false;
            }
            let out = usize::from(sub.out);
            let incoming = usize::from(sub.incoming);
            if used[out]
                || used[incoming]
                || self.state.players[out].stint_lock_remaining_live_ticks > 0
                || is_mandatory_out(&self.state.players[out])
            {
                return false;
            }
            used[out] = true;
            used[incoming] = true;
        }
        true
    }

    fn build_default_rotation_plan(
        &self,
        team_idx: usize,
        side: CommandSide,
        upcoming_offense: Option<CommandSide>,
    ) -> RotationPlan {
        let opp_score = self.state.team_states[1 - team_idx].score_on_court;
        let planned = plan_ai_substitutions(&SubstitutionPlanContext {
            team_side: side,
            team_offset: team_idx * 15,
            team_snap: &self.teams[team_idx],
            team_state: &self.state.team_states[team_idx],
            opp_score,
            players: &self.state.players,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            ruleset: &self.ruleset,
            tunables: &self.tunables,
            canonical_team_id: self.canonical_team_ids[team_idx],
            defense_gameplan: self.active_defense_gameplan(team_idx),
            rotation_script: self.team_rotation_script(team_idx),
            opponent: Some((
                &self.teams[1 - team_idx],
                self.state.team_states[1 - team_idx].active_lineup_slots,
            )),
            upcoming_offense,
        });
        let mut output = [None; crate::rotation::MAX_PLANNED_SUBSTITUTIONS];
        for (dest, &(out, incoming, priority_tier)) in output.iter_mut().zip(planned.iter()) {
            *dest = Some(Substitution {
                out,
                incoming,
                priority_tier,
            });
        }
        output
    }

    /// `PlayerRuntimeState::cumulative_stamina` is stored on a `0.0..=100.0` scale.
    fn normalized_stamina_pct(cumulative_stamina: f64) -> u8 {
        cumulative_stamina.clamp(0.0, 100.0).round() as u8
    }

    fn format_rotation_player(&self, team_idx: usize, roster_idx: u8) -> String {
        let offset = team_idx * 15;
        let rank = usize::from(roster_idx).saturating_sub(offset);
        let name = self.teams[team_idx]
            .players
            .get(rank)
            .map(|p| p.display_name.as_str())
            .unwrap_or("Player");
        let p = &self.state.players[usize::from(roster_idx)];
        let stamina_pct = Self::normalized_stamina_pct(p.cumulative_stamina);
        format!(
            "{name}(r{roster_idx}, stamina={stamina_pct}%, fouls={})",
            p.personal_fouls
        )
    }

    fn build_substitution_candidates(
        &self,
        team_idx: usize,
        side: CommandSide,
        upcoming_offense: Option<CommandSide>,
    ) -> (Vec<SubstitutionCandidate>, BTreeMap<String, String>) {
        let default_plan = self.build_default_rotation_plan(team_idx, side, upcoming_offense);
        let default_subs: Vec<Substitution> = default_plan.into_iter().flatten().collect();
        let default_valid =
            !default_subs.is_empty() && self.valid_voluntary_plan(side, &default_plan);

        let mut candidates = Vec::new();
        let empty_plan = [None; crate::rotation::MAX_PLANNED_SUBSTITUTIONS];
        candidates.push(SubstitutionCandidate {
            action: LegalAction {
                id: "keep_current".to_string(),
                label: "Keep Current Lineup".to_string(),
                description: "Make no substitutions and stay with the current 5 players on court."
                    .to_string(),
                code_score: Some(if default_valid { 0.4 } else { 1.0 }),
            },
            plan: empty_plan,
        });

        let mut seen_single_pair: Option<(u8, u8)> = None;
        if default_valid {
            if default_subs.len() == 1 {
                let sub = default_subs[0];
                seen_single_pair = Some((sub.out, sub.incoming));
                candidates.push(SubstitutionCandidate {
                    action: LegalAction {
                        id: format!("sub_out_{}_in_{}", sub.out, sub.incoming),
                        label: format!("Sub r{} out for r{}", sub.out, sub.incoming),
                        description: format!(
                            "Recommended single swap: {} out -> {} in.",
                            self.format_rotation_player(team_idx, sub.out),
                            self.format_rotation_player(team_idx, sub.incoming),
                        ),
                        code_score: Some(1.0),
                    },
                    plan: default_plan,
                });
            } else {
                let id_suffix = default_subs
                    .iter()
                    .map(|s| format!("{}_in_{}", s.out, s.incoming))
                    .collect::<Vec<_>>()
                    .join("__");
                let summary = default_subs
                    .iter()
                    .map(|s| {
                        format!(
                            "{} out -> {} in",
                            self.format_rotation_player(team_idx, s.out),
                            self.format_rotation_player(team_idx, s.incoming),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                candidates.push(SubstitutionCandidate {
                    action: LegalAction {
                        id: format!("sub_multi_{id_suffix}"),
                        label: format!("Recommended {}-Player Package", default_subs.len()),
                        description: format!("Recommended multi-player substitution: {summary}."),
                        code_score: Some(1.0),
                    },
                    plan: default_plan,
                });
            }
        }

        let offset = team_idx * 15;
        let roster_len = self.teams[team_idx].players.len().min(15);
        let eligible_on_court: Vec<u8> = self.state.team_states[team_idx]
            .active_lineup_slots
            .into_iter()
            .filter(|&r| {
                r != ROSTER_IDX_NONE
                    && self.state.players[usize::from(r)].stint_lock_remaining_live_ticks == 0
                    && !is_mandatory_out(&self.state.players[usize::from(r)])
            })
            .collect();

        let mut eligible_bench: Vec<u8> = (offset..offset + roster_len)
            .filter_map(|r| {
                let p = &self.state.players[r];
                (p.is_present && p.on_court_slot.is_none() && !is_mandatory_out(p))
                    .then_some(r as u8)
            })
            .collect();
        eligible_bench.sort_by_key(|&r| {
            (
                Reverse(Self::normalized_stamina_pct(
                    self.state.players[usize::from(r)].cumulative_stamina,
                )),
                r,
            )
        });

        for &out in &eligible_on_court {
            let mut added_for_out = 0usize;
            for &incoming in &eligible_bench {
                if added_for_out >= MAX_BENCH_OPTIONS_PER_ON_COURT_PLAYER {
                    break;
                }
                if seen_single_pair == Some((out, incoming)) {
                    continue;
                }
                let mut plan = [None; crate::rotation::MAX_PLANNED_SUBSTITUTIONS];
                plan[0] = Some(Substitution {
                    out,
                    incoming,
                    priority_tier: 3,
                });
                if !self.valid_voluntary_plan(side, &plan) {
                    continue;
                }
                let out_stam = Self::normalized_stamina_pct(
                    self.state.players[usize::from(out)].cumulative_stamina,
                );
                let in_stam = Self::normalized_stamina_pct(
                    self.state.players[usize::from(incoming)].cumulative_stamina,
                );
                let stam_delta = (f64::from(in_stam) - f64::from(out_stam)) / 100.0;
                let score = (0.35 + stam_delta.clamp(-0.30, 0.50)).clamp(0.05, 0.90);
                candidates.push(SubstitutionCandidate {
                    action: LegalAction {
                        id: format!("sub_out_{out}_in_{incoming}"),
                        label: format!("Sub r{out} out for r{incoming}"),
                        description: format!(
                            "Single swap: {} out -> {} in.",
                            self.format_rotation_player(team_idx, out),
                            self.format_rotation_player(team_idx, incoming),
                        ),
                        code_score: Some(score),
                    },
                    plan,
                });
                added_for_out += 1;
            }
        }

        let mut ctx = BTreeMap::new();
        let on_court_summary = self.state.team_states[team_idx]
            .active_lineup_slots
            .into_iter()
            .filter(|&r| r != ROSTER_IDX_NONE)
            .map(|r| self.format_rotation_player(team_idx, r))
            .collect::<Vec<_>>()
            .join(", ");
        let bench_summary = eligible_bench
            .iter()
            .map(|&r| self.format_rotation_player(team_idx, r))
            .collect::<Vec<_>>()
            .join(", ");
        let own_score = self.state.team_states[team_idx].score_on_court;
        let opp_score = self.state.team_states[1 - team_idx].score_on_court;
        ctx.insert("on_court".to_string(), on_court_summary);
        ctx.insert("bench".to_string(), bench_summary);
        ctx.insert(
            "upcoming_offense".to_string(),
            match upcoming_offense {
                Some(CommandSide::Home) => "home".to_string(),
                Some(CommandSide::Away) => "away".to_string(),
                _ => "unknown".to_string(),
            },
        );
        ctx.insert(
            "game_phase".to_string(),
            format!("{:?}", self.state.game_phase),
        );
        ctx.insert(
            "score_diff".to_string(),
            (i32::from(own_score) - i32::from(opp_score)).to_string(),
        );

        (candidates, ctx)
    }

    pub(in crate::engine) fn execute_stage2_coach_and_rotation(&mut self) {
        if matches!(
            self.state.game_phase,
            GamePhase::FreeThrows | GamePhase::InboundSetup | GamePhase::JumpBall
        ) && self.state.q1_game_clock_ever_started
        {
            let protect_ft_shooter = self
                .state
                .ft_series_queue
                .top_mut()
                .map(|ft| ft.shooter_roster_idx);
            for (side, team_idx) in [(CommandSide::Home, 0), (CommandSide::Away, 1)] {
                for r in self.state.team_states[team_idx].active_lineup_slots {
                    if r != ROSTER_IDX_NONE
                        && is_mandatory_out(&self.state.players[r as usize])
                        && !self.state.players[r as usize].fouled_out_staying_on_court
                    {
                        let shooter_slot = (Some(r) == protect_ft_shooter)
                            .then(|| self.state.players[r as usize].on_court_slot)
                            .flatten();
                        if let Some(replacement) = self.replace_disqualified_player(side, r) {
                            if let Some(slot) = shooter_slot {
                                self.state
                                    .ft_series_queue
                                    .top_mut()
                                    .unwrap()
                                    .shooter_roster_idx = replacement;
                                debug_assert_eq!(
                                    self.state.team_states[team_idx].active_lineup_slots
                                        [usize::from(slot) % 5],
                                    replacement,
                                );
                            }
                        }
                    }
                }
            }
        }
        let can_sub_phase = matches!(
            self.state.game_phase,
            GamePhase::Timeout | GamePhase::PeriodBreak | GamePhase::WhistlePendingCommit
        ) || (self.state.game_phase == GamePhase::InboundSetup
            && self.state.inbound_context.as_ref().is_some_and(|inb| {
                let p = inbound_window_permissions(&self.state, inb, &self.ruleset);
                p.home_can_sub || p.away_can_sub
            }));

        if !(self.state.quarter == 1 && !self.state.q1_game_clock_ever_started) && can_sub_phase {
            // Who is about to inbound decides offense/defense platoons; it is
            // known only for a live or timeout-suspended inbound context.
            let upcoming_offense = upcoming_offense_side(&self.state);
            for team_idx in 0..2 {
                let side = if team_idx == 0 {
                    CommandSide::Home
                } else {
                    CommandSide::Away
                };
                if self.state.game_phase == GamePhase::InboundSetup {
                    if let Some(ref inb) = self.state.inbound_context {
                        let p = inbound_window_permissions(&self.state, inb, &self.ruleset);
                        let allowed = if team_idx == 0 {
                            p.home_can_sub
                        } else {
                            p.away_can_sub
                        };
                        if !allowed {
                            continue;
                        }
                    }
                }
                for out in self.state.team_states[team_idx].active_lineup_slots {
                    if out != ROSTER_IDX_NONE
                        && is_mandatory_out(&self.state.players[usize::from(out)])
                        && !self.state.players[usize::from(out)].fouled_out_staying_on_court
                    {
                        self.replace_disqualified_player(side, out);
                    }
                }
                let policy_side = Self::policy_side(team_idx);
                let has_custom_sub = self
                    .decision_router
                    .has_custom_provider(policy_side, DecisionKind::Substitution);
                if self
                    .decision_router
                    .should_invoke(policy_side, DecisionKind::Substitution)
                {
                    let (candidates, ctx) =
                        self.build_substitution_candidates(team_idx, side, upcoming_offense);
                    if candidates.len() > 1 {
                        let legal_actions: Vec<LegalAction> =
                            candidates.iter().map(|c| c.action.clone()).collect();
                        let mut rng = || 0.5;
                        if let Some(chosen_id) = self.invoke_decision(
                            team_idx,
                            DecisionKind::Substitution,
                            None,
                            "Select a substitution plan or keep the current lineup.",
                            legal_actions,
                            ctx,
                            &mut rng,
                        ) {
                            if has_custom_sub {
                                if let Some(chosen) =
                                    candidates.iter().find(|c| c.action.id == chosen_id)
                                {
                                    if self.valid_voluntary_plan(side, &chosen.plan) {
                                        for sub in chosen.plan.into_iter().flatten() {
                                            self.apply_substitution(
                                                side,
                                                sub.out,
                                                sub.incoming,
                                                sub.priority_tier,
                                            );
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
                let observation = self.rotation_observation(team_idx, upcoming_offense);
                let policy = self
                    .policies
                    .at::<execution_hooks::PlanRotation>(observation.team.side);
                let proposed = execution_hooks::decide_without_rng(
                    policy,
                    &observation,
                    &[],
                    &(),
                    |_| Some(self.build_default_rotation_plan(team_idx, side, upcoming_offense)),
                    |output| self.valid_voluntary_plan(side, output),
                );
                if let Some(planned) =
                    self.accept_policy::<execution_hooks::PlanRotation>(team_idx, proposed)
                {
                    for sub in planned.into_iter().flatten() {
                        self.apply_substitution(side, sub.out, sub.incoming, sub.priority_tier);
                    }
                }
            }
        }

        // Update clutch coaching flags
        for team_idx in 0..2 {
            let opp_idx = 1 - team_idx;
            let opp_in_bonus_next = is_team_in_bonus(
                &self.state.team_states[opp_idx],
                self.state.quarter,
                self.state.game_clock_ds,
                &self.ruleset.fouls,
                1,
            );
            let observation = execution_hooks::IntentionalFoulObservation {
                team: self.team_policy_observation(team_idx),
                opponent_in_bonus_after_next_foul: opp_in_bonus_next,
            };
            let mode = self.intentional_foul_policy;
            // Explicit match settings take precedence over automatic coaching.
            let enabled = match mode {
                IntentionalFoulPolicy::Disabled => false,
                IntentionalFoulPolicy::ForceEnabled => true,
                IntentionalFoulPolicy::Auto => {
                    let proposed = execution_hooks::decide_without_rng(
                        self.policies
                            .at::<execution_hooks::IntentionalFoulMode>(observation.team.side),
                        &observation,
                        &[false, true],
                        &self.state.team_states[team_idx],
                        |team| {
                            let mut preview = *team;
                            update_clutch_coaching_flags(
                                &mut preview,
                                ClutchCoachingContext {
                                    opp_score: observation.team.score[opp_idx],
                                    opp_in_bonus_on_next_foul: opp_in_bonus_next,
                                    quarter: observation.team.quarter,
                                    game_clock_ds: observation.team.game_clock_ds,
                                    shot_clock_ds: observation.team.shot_clock_ds,
                                    policy: mode,
                                    foul_up_three_policy: self.teams[team_idx]
                                        .tactics
                                        .foul_up_three_policy,
                                    tunables: &self.tunables,
                                },
                            );
                            // Preserve the actual written flag, not the combined return value.
                            Some(preview.intentional_foul_mode)
                        },
                        |_| true,
                    );
                    self.accept_policy::<execution_hooks::IntentionalFoulMode>(team_idx, proposed)
                        .unwrap_or(false)
                }
            };
            self.state.team_states[team_idx].intentional_foul_mode = enabled;
        }
    }
}

#[cfg(test)]
mod unified_substitution_tests {
    use std::collections::BTreeSet;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    use crate::decision::TeamSide;
    use crate::decision::{
        DecisionInput, DecisionKind, DecisionOutput, DecisionProvider, DecisionProviderError,
        DecisionRouter, DecisionSource,
    };
    use crate::enums::{GamePhase, ROSTER_IDX_NONE};
    use crate::model::NullSimSink;
    use crate::test_common as common;
    use hoops_spec::RuleSet;

    use super::SimulationEngine;

    fn make_timeout_engine() -> SimulationEngine {
        let spec =
            common::make_init_spec_with_ruleset(42, RuleSet::nba_default(), "home", "away", 12);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        engine.state.q1_game_clock_ever_started = true;
        engine.state.quarter = 2;
        engine.state.game_clock_ds = 3000;
        engine.state.game_phase = GamePhase::Timeout;
        for p in &mut engine.state.players {
            p.stint_lock_remaining_live_ticks = 0;
        }
        engine
    }

    fn assert_5v5_invariants(engine: &SimulationEngine) {
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let slots = engine.state.team_states[team_idx].active_lineup_slots;
            let mut seen = BTreeSet::new();
            for (slot_idx, &r) in slots.iter().enumerate() {
                assert_ne!(r, ROSTER_IDX_NONE, "team {team_idx} slot {slot_idx} empty");
                let ru = usize::from(r);
                assert!(
                    (offset..offset + 15).contains(&ru),
                    "roster {r} out of range for team {team_idx}"
                );
                assert!(seen.insert(r), "duplicate roster {r} on team {team_idx}");
                assert_eq!(
                    engine.state.players[ru].on_court_slot,
                    Some((team_idx * 5 + slot_idx) as u8),
                    "slot mismatch for roster {r}"
                );
            }
            let on_court_count = (offset..offset + 15)
                .filter(|&r| engine.state.players[r].on_court_slot.is_some())
                .count();
            assert_eq!(on_court_count, 5, "team {team_idx} must have 5 on court");
        }
    }

    struct PickFirstSingleSwapProvider {
        calls: AtomicUsize,
        chosen_id: Mutex<Option<String>>,
    }

    impl DecisionProvider for PickFirstSingleSwapProvider {
        fn id(&self) -> &str {
            "test_sub_swap"
        }

        fn decide(
            &self,
            input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(input.kind, DecisionKind::Substitution);
            assert_eq!(input.observation.actor_roster_idx, None);
            assert!(
                input.legal_actions.iter().any(|a| a.id == "keep_current"),
                "keep_current must always be offered"
            );
            // Verify stamina percentages are normalized on 0..=100% (never >100%).
            let on_court_ctx = input
                .observation
                .context
                .get("on_court")
                .expect("on_court context present");
            assert!(on_court_ctx.contains("stamina=85%"), "got: {on_court_ctx}");
            assert!(
                !on_court_ctx.contains("8500%"),
                "unnormalized stamina: {on_court_ctx}"
            );

            let swap = input
                .legal_actions
                .iter()
                .find(|a| a.id.starts_with("sub_out_"))
                .expect("expected at least one legal single-player swap candidate");
            *self.chosen_id.lock().unwrap() = Some(swap.id.clone());
            Ok(DecisionOutput {
                action_id: swap.id.clone(),
                confidence: Some(0.95),
                probabilities: None,
                rationale: Some("test swap".to_string()),
                source: DecisionSource::Code {
                    provider_id: self.id().to_string(),
                },
            })
        }
    }

    struct IllegalActionProvider {
        calls: AtomicUsize,
    }

    impl DecisionProvider for IllegalActionProvider {
        fn id(&self) -> &str {
            "test_sub_illegal"
        }

        fn decide(
            &self,
            input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(input.kind, DecisionKind::Substitution);
            Ok(DecisionOutput {
                action_id: "sub_out_99_in_99".to_string(),
                confidence: Some(1.0),
                probabilities: None,
                rationale: None,
                source: DecisionSource::Code {
                    provider_id: self.id().to_string(),
                },
            })
        }
    }

    struct TransportErrorProvider {
        calls: AtomicUsize,
    }

    impl DecisionProvider for TransportErrorProvider {
        fn id(&self) -> &str {
            "test_sub_transport_err"
        }

        fn decide(
            &self,
            input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(input.kind, DecisionKind::Substitution);
            Err(DecisionProviderError::Transport(
                "simulated provider timeout".to_string(),
            ))
        }
    }

    #[test]
    fn unified_substitution_provider_executes_legal_swap() {
        let mut engine = make_timeout_engine();
        engine.state.players[0].cumulative_stamina = 85.0;
        engine.state.players[0].burst_energy = 85.0;

        let provider = Arc::new(PickFirstSingleSwapProvider {
            calls: AtomicUsize::new(0),
            chosen_id: Mutex::new(None),
        });
        let mut router = DecisionRouter::default();
        router.set_scoped_provider(TeamSide::Home, DecisionKind::Substitution, provider.clone());
        engine.set_decision_router(router);

        engine.execute_stage2_coach_and_rotation();

        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        let chosen_id = provider
            .chosen_id
            .lock()
            .unwrap()
            .clone()
            .expect("provider should have chosen a swap");
        let rest = chosen_id.strip_prefix("sub_out_").unwrap();
        let (out_str, in_str) = rest.split_once("_in_").unwrap();
        let out_r: u8 = out_str.parse().unwrap();
        let in_r: u8 = in_str.parse().unwrap();

        assert_eq!(engine.state.players[usize::from(out_r)].on_court_slot, None);
        assert!(engine.state.players[usize::from(in_r)]
            .on_court_slot
            .is_some());
        assert!(engine.state.team_states[0]
            .active_lineup_slots
            .contains(&in_r));
        assert!(!engine.state.team_states[0]
            .active_lineup_slots
            .contains(&out_r));
        assert_5v5_invariants(&engine);
    }

    #[test]
    fn unified_substitution_illegal_action_falls_back_preserving_5v5() {
        let mut engine = make_timeout_engine();
        // Exhaust starter 0 so the built-in heuristic fallback substitutes them out.
        engine.state.players[0].cumulative_stamina = 20.0;
        engine.state.players[0].burst_energy = 20.0;

        let provider = Arc::new(IllegalActionProvider {
            calls: AtomicUsize::new(0),
        });
        let mut router = DecisionRouter::default();
        router.set_scoped_provider(TeamSide::Home, DecisionKind::Substitution, provider.clone());
        engine.set_decision_router(router);

        engine.execute_stage2_coach_and_rotation();

        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            engine.state.players[0].on_court_slot, None,
            "built-in heuristic fallback should sub out exhausted starter 0"
        );
        assert_5v5_invariants(&engine);
    }

    #[test]
    fn unified_substitution_transport_error_falls_back_preserving_5v5() {
        let mut engine = make_timeout_engine();
        // Exhaust starter 0 so the built-in heuristic fallback substitutes them out.
        engine.state.players[0].cumulative_stamina = 20.0;
        engine.state.players[0].burst_energy = 20.0;

        let provider = Arc::new(TransportErrorProvider {
            calls: AtomicUsize::new(0),
        });
        let mut router = DecisionRouter::default();
        router.set_scoped_provider(TeamSide::Home, DecisionKind::Substitution, provider.clone());
        engine.set_decision_router(router);

        engine.execute_stage2_coach_and_rotation();

        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            engine.state.players[0].on_court_slot, None,
            "built-in heuristic fallback should sub out exhausted starter 0 on transport error"
        );
        assert_5v5_invariants(&engine);
    }
}
