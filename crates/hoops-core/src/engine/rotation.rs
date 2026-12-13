// 轮换模块：换人执行、犯满或驱逐后的强制补位与 Stage 2 教练轮换。

use crate::decision::{
    self, ReplacementObservation, RotationObservation, RotationPlan, RotationPlayer, Substitution,
};
use crate::rotation::{
    is_mandatory_out, is_player_eligible_for_sub_in, plan_ai_substitutions, upcoming_offense_side,
    update_clutch_coaching_flags, ClutchCoachingContext, SubstitutionPlanContext,
};
use crate::rules::{inbound_window_permissions, is_team_in_bonus, validate_substitution};
use crate::state::ScreenReadinessPair;
use crate::{enums::*, events::*};

use super::SimulationEngine;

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

        self.state.screen_readiness_pair[team_idx] = ScreenReadinessPair::default();
        self.state.offball_spacing_hysteresis.clear_side(team_idx);
        self.state.players[out_r as usize].on_court_slot = None;
        self.state.players[out_r as usize].stint_lock_remaining_live_ticks = 0;

        self.state.players[in_r as usize].on_court_slot = Some(slot_pos);
        self.state.players[in_r as usize].x_m = out_x;
        self.state.players[in_r as usize].y_m = out_y;
        self.state.players[in_r as usize].vx_m_s = 0.0;
        self.state.players[in_r as usize].vy_m_s = 0.0;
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
        self.state
            .offball_spacing_hysteresis
            .clear_slot(team_idx * 5 + lineup_idx);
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

        self.push_event(GameRecordEventPayload::SubstitutionApplied {
            team_side: team_idx as u8,
            out_roster_idx: out_r,
            in_roster_idx: in_r,
            sub_priority_tier: tier,
            out_player_cum_court_time_ds: out_time,
        });
    }

    pub(super) fn replace_disqualified_player(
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
            .at::<decision::ReplaceDisqualified>(Self::policy_side(team_idx));
        let compatibility = policy.is_legacy();
        let mut legal = [None; 15];
        let candidate_count = if compatibility {
            0
        } else {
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
        let proposed = decision::decide_without_rng(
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
            |choice| compatibility || choices.contains(choice),
        );
        // Mandatory removal cannot be cancelled by a policy. If it abstains or
        // returns an illegal choice, the engine takes the first eligible option.
        let chosen = self
            .accept_policy::<decision::ReplaceDisqualified>(team_idx, proposed)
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

    pub(super) fn execute_stage2_coach_and_rotation(&mut self) {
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
                let compatibility = self
                    .policies
                    .at::<decision::PlanRotation>(Self::policy_side(team_idx))
                    .is_legacy();
                if !compatibility {
                    for out in self.state.team_states[team_idx].active_lineup_slots {
                        if out != ROSTER_IDX_NONE
                            && is_mandatory_out(&self.state.players[usize::from(out)])
                            && !self.state.players[usize::from(out)].fouled_out_staying_on_court
                        {
                            self.replace_disqualified_player(side, out);
                        }
                    }
                }
                let observation = self.rotation_observation(team_idx, upcoming_offense);
                let policy = self
                    .policies
                    .at::<decision::PlanRotation>(observation.team.side);
                let opp_score = self.state.team_states[1 - team_idx].score_on_court;
                let proposed = decision::decide_without_rng(
                    policy,
                    &observation,
                    &[],
                    &(),
                    |_| {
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
                            defense_strategy: self.team_defense_strategy(team_idx),
                            opponent: Some((
                                &self.teams[1 - team_idx],
                                self.state.team_states[1 - team_idx].active_lineup_slots,
                            )),
                            upcoming_offense,
                        });
                        let mut output = [None; crate::rotation::MAX_PLANNED_SUBSTITUTIONS];
                        for (dest, &(out, incoming, priority_tier)) in
                            output.iter_mut().zip(planned.iter())
                        {
                            *dest = Some(Substitution {
                                out,
                                incoming,
                                priority_tier,
                            });
                        }
                        Some(output)
                    },
                    |output| compatibility || self.valid_voluntary_plan(side, output),
                );
                if let Some(planned) =
                    self.accept_policy::<decision::PlanRotation>(team_idx, proposed)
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
            let observation = decision::IntentionalFoulObservation {
                team: self.team_policy_observation(team_idx),
                opponent_in_bonus_after_next_foul: opp_in_bonus_next,
            };
            let mode = self.intentional_foul_policy;
            // Explicit match settings take precedence over automatic coaching.
            let enabled = match mode {
                IntentionalFoulPolicy::Disabled => false,
                IntentionalFoulPolicy::ForceEnabled => true,
                IntentionalFoulPolicy::Auto => {
                    let proposed = decision::decide_without_rng(
                        self.policies
                            .at::<decision::IntentionalFoulMode>(observation.team.side),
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
                    self.accept_policy::<decision::IntentionalFoulMode>(team_idx, proposed)
                        .unwrap_or(false)
                }
            };
            self.state.team_states[team_idx].intentional_foul_mode = enabled;
        }
    }
}
