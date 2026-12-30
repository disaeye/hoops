use crate::{config_ir::*, enums::*, state::*, tunables::*};

/// Intra-tick kinematic and contact inputs for biomechanical stamina accounting (0-alloc).
#[derive(Debug, Clone, Copy, Default)]
pub struct StaminaTickKinematics {
    pub prev_vel_xyz: [f64; 3],
    pub has_prev_vel: bool,
    pub contact_impulse_ns: f64,
    pub high_contact_load: bool,
}

/// Dual-layer biomechanical stamina update on live-clock ticks (`game_clock_running` advancing) (§4.2).
///
/// Continuous critical-power (W'-balance) formulation:
/// 1. Locomotion intensity `u_move` accounts for lateral defensive-slide (`~1.42x`) and backpedal (`~1.22x`)
///    metabolic cost plus isometric defensive stance load, so max `DefSlide` drains acute burst energy instead of recovering.
/// 2. Horizontal acceleration & eccentric braking work (`|dv/dt| / g`) and vertical jump takeoff work (`mgh`)
///    are scaled by body mass `(weight_kg / 98.0)^0.20`.
/// 3. Strictly C0-continuous across critical power `u_cp = burst_drain_speed_trigger_u` (zero cliff jump),
///    with symmetric Newton's 3rd Law contact impulse drain.
pub fn update_stamina_live_tick(
    player: &mut PlayerRuntimeState,
    snap: &CompiledPlayerSnapshot,
    is_on_court: bool,
    kin: StaminaTickKinematics,
    tunables: &EngineTunables,
) {
    const DT_S: f64 = 0.1;
    let max_spd = crate::world_physics::offball_speed_mps_with_bounds(
        snap.attributes[AttrIdx::TopSpeed],
        tunables.physics.max_offball_speed_min_max_m_s,
    );
    let stamina_rating = f64::from(snap.attributes[AttrIdx::StaminaRating]);
    let stamina_factor = (tunables.stamina.stamina_factor_base
        - tunables.stamina.stamina_factor_slope * (stamina_rating / 99.0))
        .max(0.35);

    if is_on_court {
        let speed_m_s = libm::hypot(player.vx_m_s, player.vy_m_s);
        let u_raw = (speed_m_s / max_spd.max(1.0)).clamp(0.0, 1.2);
        let dir_mult = if speed_m_s > 0.05 {
            let cos_f = ((player.vx_m_s * libm::cos(player.facing_rad)
                + player.vy_m_s * libm::sin(player.facing_rad))
                / speed_m_s)
                .clamp(-1.0, 1.0);
            let sin2_f = (1.0 - cos_f * cos_f).max(0.0);
            let back_f = (-cos_f).max(0.0);
            1.0 + 0.42 * sin2_f + 0.22 * back_f
        } else {
            1.0
        };
        let stance_iso = match player.action_state {
            PlayerActionState::DefSlide | PlayerActionState::BoxOut => 0.08,
            _ => 0.0,
        };
        let u_move = u_raw * dir_mult + stance_iso;

        // Mechanical acceleration / eccentric braking power |dv/dt| / g (zero when airborne or no prev vel)
        let u_accel = if kin.has_prev_vel && player.z_m <= 0.02 && player.vz_m_s <= 0.05 {
            let dvx = player.vx_m_s - kin.prev_vel_xyz[0];
            let dvy = player.vy_m_s - kin.prev_vel_xyz[1];
            let a_g = (libm::hypot(dvx, dvy) / (DT_S * crate::world_physics::GRAVITY_M_S2))
                .clamp(0.0, 1.2);
            let is_braking = dvx * kin.prev_vel_xyz[0] + dvy * kin.prev_vel_xyz[1] < 0.0;
            0.30 * a_g * if is_braking { 0.65 } else { 1.0 }
        } else {
            0.0
        };

        let mass_kg = snap.physical.weight_kg.clamp(65.0, 150.0);
        let mass_scale = libm::pow((mass_kg / 98.0).clamp(0.70, 1.45), 0.20);
        let u_eff = ((u_move + u_accel) * mass_scale).clamp(0.0, 1.8);

        let u_cp = tunables.stamina.burst_drain_speed_trigger_u.clamp(0.15, 1.0);
        // Continuous W'-balance across u_cp (zero discontinuity at u_eff == u_cp)
        let mut delta_burst = if u_eff > u_cp {
            -tunables.stamina.burst_drain_speed_coeff * (u_eff - u_cp) * stamina_factor
        } else {
            tunables.stamina.burst_recovery_rate
                * ((u_cp - u_eff) / u_cp)
                * (player.cumulative_stamina / 100.0)
                / stamina_factor
        };

        // Vertical jump takeoff concentric work (mgh); explosive takeoff suppresses passive recovery
        if kin.has_prev_vel && kin.prev_vel_xyz[2] <= 0.05 && player.vz_m_s > 0.50 {
            let jump_h =
                (player.vz_m_s * player.vz_m_s) / (2.0 * crate::world_physics::GRAVITY_M_S2);
            if delta_burst > 0.0 {
                delta_burst = 0.0;
            }
            delta_burst -= 1.35 * (jump_h / 0.86) * mass_scale * stamina_factor;
        }

        // Symmetric Newton's 3rd Law contact impulse load (single source of truth)
        let impulse_load = (kin.contact_impulse_ns / (mass_kg * 2.5)).clamp(0.0, 2.0);
        let c_load = if impulse_load > 0.0 {
            impulse_load
        } else if kin.high_contact_load {
            1.0
        } else {
            0.0
        };
        if c_load > 0.0 {
            // Suppress passive recovery while absorbing active physical contact
            if delta_burst > 0.0 {
                delta_burst = 0.0;
            }
            delta_burst -= tunables.stamina.burst_drain_contact_coeff * c_load * stamina_factor;
        }

        player.burst_energy = (player.burst_energy + delta_burst)
            .min(player.cumulative_stamina)
            .clamp(0.0, 100.0);

        let ratio = ((100.0 - player.burst_energy) / 100.0).clamp(0.0, 1.0);
        let cum_drain = (tunables.stamina.cum_stamina_base_drain_per_live_tick
            + tunables.stamina.cum_stamina_burst_load_coeff * ratio)
            * stamina_factor;
        player.cumulative_stamina = (player.cumulative_stamina - cum_drain).clamp(0.0, 100.0);
        if player.burst_energy > player.cumulative_stamina {
            player.burst_energy = player.cumulative_stamina;
        }
        player.stint_lock_remaining_live_ticks =
            player.stint_lock_remaining_live_ticks.saturating_sub(1);
    } else {
        player.cumulative_stamina = (player.cumulative_stamina
            + tunables.stamina.bench_stamina_recovery_per_live_tick)
            .clamp(0.0, 100.0);
        player.burst_energy = player.cumulative_stamina;
    }
}

/// Discrete 1-Tick `DeadTime` stamina recovery (§4.2).
pub fn apply_deadtime_stamina_recovery(
    players: &mut [PlayerRuntimeState; 30],
    reason_tag: u8,
    tunables: &EngineTunables,
) {
    let delta = match reason_tag {
        0..=2 => tunables.stamina.timeout_stamina_recovery,
        3 => tunables.stamina.period_break_stamina_recovery,
        4 => tunables.stamina.halftime_stamina_recovery,
        _ => 0.0,
    };
    if delta <= 0.0 {
        return;
    }
    for p in players.iter_mut() {
        if p.is_present {
            p.cumulative_stamina = (p.cumulative_stamina + delta).clamp(0.0, 100.0);
            p.burst_energy = p.cumulative_stamina;
        }
    }
}

#[inline]
pub fn compute_fatigue_penalty(cum_stamina: f64, tunables: &EngineTunables) -> f64 {
    let threshold = tunables.stamina.fatigue_penalty_threshold.clamp(1.0, 100.0);
    let depletion = (1.0 - cum_stamina / 100.0).clamp(0.0, 1.0);
    let overload = ((threshold - cum_stamina) / threshold).clamp(0.0, 1.0);
    0.30 * depletion + 0.70 * libm::pow(overload, tunables.stamina.fatigue_penalty_exponent)
}

pub fn player_fatigue(player: &PlayerRuntimeState, tunables: &EngineTunables) -> f64 {
    let chronic = compute_fatigue_penalty(player.cumulative_stamina, tunables);
    let acute = ((player.cumulative_stamina - player.burst_energy) / 100.0).clamp(0.0, 1.0);
    (chronic + 0.40 * acute).min(1.0)
}

#[inline]
pub fn canonical_actor_id(canonical_team_id: u8, team_roster_rank: usize) -> u8 {
    (canonical_team_id << 4) | ((team_roster_rank as u8) & 0x0F)
}

#[inline]
pub fn is_player_eligible_for_sub_in(
    p: &PlayerRuntimeState,
    ruleset: &RuleSet,
    on_court_count: usize,
    correctable_ft_exception: bool,
) -> bool {
    if !p.is_present
        || p.on_court_slot.is_some()
        || p.ejected
        || p.locked_out_for_game
        || p.foul_out_seq.is_some()
    {
        return false;
    }
    match p.injury_state {
        PlayerInjuryState::Healthy => {}
        _ => return false,
    }
    if ruleset.roster.fiba_sub_clock_run_reentry_rule
        && p.fiba_sub_reentry_lock == FibaSubReentryLock::SubbedOutCannotReenter
        && on_court_count >= 5
        && !correctable_ft_exception
    {
        return false;
    }
    true
}

/// NBA Rule 3 §I: retain a sixth-fouled player when all substitutes are
/// disqualified. For an injury/ejection, restore the most recently fouled-out
/// eligible substitute in inverse disqualification order.
pub fn retain_or_restore_nba_short_handed_player(
    state: &mut GameState,
    side: CommandSide,
    out_r: u8,
    ruleset: &RuleSet,
) -> Option<u8> {
    if ruleset.fouls.short_handed_rule != 0 {
        return None;
    }
    let team_idx = side.team_index()?;
    let out = usize::from(out_r);
    if out >= 30
        || !is_mandatory_out(&state.players[out])
        || state.players[out].fouled_out_staying_on_court
    {
        return None;
    }
    let offset = team_idx * 15;
    if (offset..offset + 15)
        .any(|r| is_player_eligible_for_sub_in(&state.players[r], ruleset, 1, true))
    {
        return None;
    }
    if state.players[out].ejected {
        let replacement = (offset..offset + 15)
            .filter(|&r| state.players[r].foul_out_seq.is_some())
            .filter(|&r| !state.players[r].ejected)
            .filter(|&r| matches!(state.players[r].injury_state, PlayerInjuryState::Healthy))
            .max_by_key(|&r| state.players[r].foul_out_seq);
        let restore = replacement?;
        let slot = state.players[out].on_court_slot?;
        let roster_rank = restore - offset;
        state.players[out].on_court_slot = None;
        state.team_states[team_idx].active_lineup_slots[usize::from(slot) % 5] = restore as u8;
        state.players[restore].on_court_slot = Some(slot);
        state.players[restore].fouled_out_staying_on_court = true;
        Some(roster_rank as u8 + offset as u8)
    } else {
        state.players[out].fouled_out_staying_on_court = true;
        Some(out_r)
    }
}

#[inline]
pub fn is_mandatory_out(p: &PlayerRuntimeState) -> bool {
    p.ejected
        || p.locked_out_for_game
        || p.foul_out_seq.is_some()
        || !matches!(p.injury_state, PlayerInjuryState::Healthy)
}

/// Maximum planned substitutions in one rotation pass. A team has at most 15
/// players on the roster, so a single pass can never plan more than 15 swaps.
pub const MAX_PLANNED_SUBSTITUTIONS: usize = 15;

/// A planned substitution: `(out_roster_idx, in_roster_idx, sub_priority_tier)`.
pub type PlannedSubstitution = (u8, u8, u8);

/// Fixed-capacity, allocation-free plan buffer for [`plan_ai_substitutions`].
#[derive(Debug, Clone, Copy)]
pub struct SubstitutionPlan {
    entries: [PlannedSubstitution; MAX_PLANNED_SUBSTITUTIONS],
    len: usize,
}

impl Default for SubstitutionPlan {
    fn default() -> Self {
        Self {
            entries: [(0, 0, 0); MAX_PLANNED_SUBSTITUTIONS],
            len: 0,
        }
    }
}

impl SubstitutionPlan {
    #[inline]
    fn push(&mut self, out_r: u8, in_r: u8, tier: u8) {
        if self.len >= MAX_PLANNED_SUBSTITUTIONS {
            return;
        }
        self.entries[self.len] = (out_r, in_r, tier);
        self.len += 1;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[PlannedSubstitution] {
        &self.entries[..self.len]
    }

    #[inline]
    pub fn iter(&self) -> core::slice::Iter<'_, PlannedSubstitution> {
        self.as_slice().iter()
    }
}

impl<'a> IntoIterator for &'a SubstitutionPlan {
    type Item = &'a PlannedSubstitution;
    type IntoIter = core::slice::Iter<'a, PlannedSubstitution>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl core::ops::Deref for SubstitutionPlan {
    type Target = [PlannedSubstitution];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

/// The functional-role minimums a lineup must satisfy (§9).
///
/// The indices refer to `PlayerFunctionalProfile::scores`:
/// `0=primary_creator`, `2=spacer`, `6=point_of_attack`, `7=rim_protection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineupConstraintCheck {
    pub missing_primary_creators: u8,
    pub missing_spacers: u8,
    pub missing_point_of_attack: u8,
    pub missing_rim_protectors: u8,
    /// Opponent body tiers with no on-court defender whose guard_tiers covers it.
    pub missing_guard_tiers: u8,
}

impl LineupConstraintCheck {
    /// Total number of unsatisfied functional minimums.
    pub fn violations(&self) -> u32 {
        u32::from(self.missing_primary_creators)
            + u32::from(self.missing_spacers)
            + u32::from(self.missing_point_of_attack)
            + u32::from(self.missing_rim_protectors)
            + u32::from(self.missing_guard_tiers)
    }

    pub fn is_satisfied(&self) -> bool {
        self.violations() == 0
    }
}

/// Evaluate the functional lineup constraints for a set of on-court players.
///
/// A player counts toward a role when its functional score clears the role
/// threshold. When the closing small-ball exemption is set, the rim-protection
/// and point-of-attack minimums are waived.
pub fn check_lineup_constraints(
    lineup: &[usize],
    players: &[PlayerRuntimeState; 30],
    team_snap: &CompiledTeamSnapshot,
    team_offset: usize,
    constraints: &CompiledLineupConstraintsV2,
    opponent: Option<(&CompiledTeamSnapshot, [u8; 5])>,
    closing_lineup: bool,
) -> LineupConstraintCheck {
    let role_qualifies = |role: usize, score: f64| -> bool {
        match role {
            0 => score >= 55.0,
            2 => score >= 55.0,
            6 => score >= 55.0,
            7 => score >= 55.0,
            _ => false,
        }
    };
    let mut counts = [0u8; 4];
    for &roster in lineup {
        if roster == ROSTER_IDX_NONE as usize || roster >= 30 {
            continue;
        }
        let rank = roster.saturating_sub(team_offset);
        let Some(snap) = team_snap.players.get(rank) else {
            continue;
        };
        if !players[roster].is_present {
            continue;
        }
        for (slot, role) in [0usize, 2, 6, 7].into_iter().enumerate() {
            if role_qualifies(role, snap.functional.scores[role]) {
                counts[slot] += 1;
            }
        }
    }
    let small_ball_exempt = constraints.closing_five_small_ball_exempt && closing_lineup;
    let mut missing_guard_tiers = 0u8;
    if !small_ball_exempt {
        if let Some((opponent_snap, opponent_lineup)) = opponent {
            let mut required = [false; 5];
            for roster in opponent_lineup {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = usize::from(roster) % 15;
                let Some(snapshot) = opponent_snap.players.get(rank) else {
                    continue;
                };
                let height = snapshot.physical.height_cm;
                let tier = if height < 192.0 {
                    0
                } else if height <= 198.0 {
                    1
                } else if height <= 204.0 {
                    2
                } else if height <= 210.0 {
                    3
                } else {
                    4
                };
                required[tier] = true;
            }
            for (tier, &is_required) in required.iter().enumerate() {
                if is_required
                    && !lineup.iter().any(|&roster| {
                        roster != ROSTER_IDX_NONE as usize
                            && roster < 30
                            && players[roster].is_present
                            && team_snap
                                .players
                                .get(roster.saturating_sub(team_offset))
                                .is_some_and(|snapshot| snapshot.functional.guard_tiers[tier])
                    })
                {
                    missing_guard_tiers = missing_guard_tiers.saturating_add(1);
                }
            }
        }
    }
    LineupConstraintCheck {
        missing_primary_creators: constraints.min_primary_creators.saturating_sub(counts[0]),
        missing_spacers: constraints.min_spacers.saturating_sub(counts[1]),
        missing_point_of_attack: if small_ball_exempt {
            0
        } else {
            constraints.min_point_of_attack.saturating_sub(counts[2])
        },
        missing_rim_protectors: if small_ball_exempt {
            0
        } else {
            constraints.min_rim_protectors.saturating_sub(counts[3])
        },
        missing_guard_tiers,
    }
}

/// 6-tier strict total order AI rotation (`P1 ≻ P0 ≻ P2 ≻ P3 ≻ P4 ≻ P5`, §9).
/// The side about to inbound when the dead-ball rotation planner runs: the
/// live inbound context during `InboundSetup`, or the inbound suspended
/// behind a timeout. `None` while the next possession is undecided (a ruling
/// awaiting commit, a period break or live play), so platoons never guess.
pub fn upcoming_offense_side(state: &GameState) -> Option<CommandSide> {
    match state.game_phase {
        GamePhase::InboundSetup => state.inbound_context.as_ref().map(|inb| inb.side),
        GamePhase::Timeout => {
            let len = usize::from(state.suspended_states.len).min(4);
            state.suspended_states.items[..len]
                .iter()
                .rev()
                .find_map(|s| match s {
                    Some(SuspendedGameState::Inbound(inb)) => Some(inb.side),
                    _ => None,
                })
        }
        _ => None,
    }
}

/// Context inputs for dead-ball rotation planning in [`plan_ai_substitutions`].
pub struct SubstitutionPlanContext<'a> {
    pub team_side: CommandSide,
    /// Roster slice offset: `0` for Home (`0..15`), `15` for Away (`15..30`).
    pub team_offset: usize,
    pub team_snap: &'a CompiledTeamSnapshot,
    pub team_state: &'a TeamRuntimeState,
    pub opp_score: u16,
    pub players: &'a [PlayerRuntimeState; 30],
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub ruleset: &'a RuleSet,
    pub tunables: &'a EngineTunables,
    pub canonical_team_id: u8,
    pub defense_gameplan: Option<&'a CompiledDefenseGameplan>,
    pub rotation_script: Option<&'a CompiledRotationScript>,
    pub opponent: Option<(&'a CompiledTeamSnapshot, [u8; 5])>,
    pub upcoming_offense: Option<CommandSide>,
}

/// Fills a fixed-capacity [`SubstitutionPlan`]; no heap allocation occurs on
/// this path so the dead-ball rotation planner stays allocation-free.
pub fn plan_ai_substitutions(ctx: &SubstitutionPlanContext<'_>) -> SubstitutionPlan {
    let &SubstitutionPlanContext {
        team_side,
        team_offset,
        team_snap,
        team_state,
        opp_score,
        players,
        quarter,
        game_clock_ds,
        ruleset,
        tunables,
        canonical_team_id,
        defense_gameplan,
        rotation_script,
        opponent,
        upcoming_offense,
    } = ctx;
    let empty_rotation_script = CompiledRotationScript::default();
    let rotation_script = rotation_script.unwrap_or(&empty_rotation_script);
    let mut subs = SubstitutionPlan::default();
    let roster_len = team_snap.players.len().min(15);
    let score_diff = (team_state.score_on_court as i32) - (opp_score as i32);
    let is_fiba = ruleset.roster.fiba_sub_clock_run_reentry_rule;

    let mut on_court_buf = [0usize; 5];
    let mut on_court_len = 0usize;
    for &r in &team_state.active_lineup_slots {
        if r != ROSTER_IDX_NONE && (r as usize) < team_offset + roster_len {
            on_court_buf[on_court_len] = r as usize;
            on_court_len += 1;
        }
    }
    let on_court_count = on_court_len;

    let mut used_in = [false; 30];
    let mut used_out = [false; 30];

    let pick_best_bench = |role_pref: usize,
                           allow_locked_reentry: bool,
                           prefer_deep_bench: bool,
                           max_fouls_excl: Option<u8>,
                           used: &[bool; 30]|
     -> Option<usize> {
        const TIE_EPS: f64 = 1.0e-9;
        let sub_in_floor = tunables.coach.rotation_sub_in_stamina;
        let mut best: Option<(usize, u8, f64, f64, u8)> = None;
        for rank in 0..roster_len {
            let r = team_offset + rank;
            if used[r] {
                continue;
            }
            let p = &players[r];
            if !p.is_present
                || p.on_court_slot.is_some()
                || p.ejected
                || p.locked_out_for_game
                || p.foul_out_seq.is_some()
                || !matches!(p.injury_state, PlayerInjuryState::Healthy)
            {
                continue;
            }
            if max_fouls_excl.is_some_and(|limit| p.personal_fouls >= limit) {
                continue;
            }
            if is_fiba
                && p.fiba_sub_reentry_lock == FibaSubReentryLock::SubbedOutCannotReenter
                && !allow_locked_reentry
            {
                continue;
            }
            let snap = &team_snap.players[rank];
            let role_score = snap.functional.scores[role_pref.min(8)];
            let cid = canonical_actor_id(canonical_team_id, rank);
            let ready_tier = u8::from(p.cumulative_stamina >= sub_in_floor);
            // 正常轮换按“已恢复体能的首发/核心轮换优先 + 角色适配 + 体能微调”选人，
            // 避免 100.0% 体能的饮水机球员永远压过 95% 体能的休息完毕首发核心；
            // 垃圾时间则反过来优先派替补出场。
            let tier_bonus = if prefer_deep_bench {
                if rank >= 5 {
                    25.0
                } else {
                    0.0
                }
            } else if rank < 5 {
                28.0
            } else if rank < 8 {
                12.0
            } else {
                0.0
            };
            let eff_score = tier_bonus + role_score + p.cumulative_stamina * 0.08;
            let cand = (r, ready_tier, eff_score, p.cumulative_stamina, cid);
            let better = match best {
                None => true,
                Some(b) => {
                    let score_tie = (cand.2 - b.2).abs() <= TIE_EPS;
                    let stam_tie = (cand.3 - b.3).abs() <= TIE_EPS;
                    cand.1 > b.1
                        || (cand.1 == b.1 && cand.2 > b.2 + TIE_EPS)
                        || (cand.1 == b.1 && score_tie && cand.3 > b.3 + TIE_EPS)
                        || (cand.1 == b.1 && score_tie && stam_tie && cand.4 < b.4)
                }
            };
            if better {
                best = Some(cand);
            }
        }
        best.map(|b| b.0)
    };

    // P1: Mandatory out (bypasses P0 lock & allows locked reentry only if no unlocked bench left)
    let mut still_on = [0usize; 5];
    let mut still_on_len = 0usize;
    for &r in &on_court_buf[..on_court_len] {
        let p = &players[r];
        if is_mandatory_out(p) && !p.fouled_out_staying_on_court {
            let bench = pick_best_bench(0, false, false, None, &used_in)
                .or_else(|| pick_best_bench(0, true, false, None, &used_in));
            if let Some(in_r) = bench {
                used_in[in_r] = true;
                used_out[r] = true;
                subs.push(r as u8, in_r as u8, 0); // P1 = tier 0
                still_on[still_on_len] = in_r;
                still_on_len += 1;
                continue;
            }
        }
        // If no legal replacement exists (e.g. an extreme-depletion game),
        // retain the player in the working lineup rather than silently making
        // the planner believe the team has an empty slot.
        still_on[still_on_len] = r;
        still_on_len += 1;
    }
    on_court_buf = still_on;
    on_court_len = still_on_len;

    // For P2..P5, respect P0 stint lock (`stint_lock_remaining_live_ticks > 0`) & FIBA SubbedInCannotLeave
    let stagger_groups =
        defense_gameplan.map_or(&[][..], |strategy| strategy.stagger_groups.as_slice());
    let stagger_safe_to_remove = |r: usize, lineup: &[usize], already_out: &[bool; 30]| -> bool {
        let rank = r.saturating_sub(team_offset) as u8;
        stagger_groups.iter().all(|group| {
            let partner_rank = if group[0] == rank {
                Some(group[1])
            } else if group[1] == rank {
                Some(group[0])
            } else {
                None
            };
            partner_rank.is_none_or(|partner| {
                lineup.iter().any(|&candidate| {
                    candidate != r
                        && candidate != usize::from(ROSTER_IDX_NONE)
                        && !already_out[candidate]
                        && candidate.saturating_sub(team_offset) as u8 == partner
                })
            })
        })
    };
    let can_sub_out_voluntary =
        |r: usize, used: &[bool; 30], lineup: &[usize], already_out: &[bool; 30]| -> bool {
            let p = &players[r];
            if used[r]
                || already_out[r]
                || !stagger_safe_to_remove(r, lineup, already_out)
                || p.stint_lock_remaining_live_ticks > 0
            {
                return false;
            }
            if is_fiba && p.fiba_sub_reentry_lock == FibaSubReentryLock::SubbedInCannotLeave {
                return false;
            }
            true
        };

    // P2: Foul trouble protection
    let foul_thresholds = if is_fiba {
        tunables.coach.rotation_foul_trouble_fiba_q1_h1_q3
    } else {
        tunables.coach.rotation_foul_trouble_nba_q1_h1_q3
    };
    let foul_unlock =
        quarter >= 4 && game_clock_ds <= tunables.coach.rotation_foul_unlock_q4_clock_ds;
    if !foul_unlock {
        let limit = match quarter {
            1 => foul_thresholds[0],
            2 => foul_thresholds[1],
            3 => foul_thresholds[2],
            _ => 255,
        };
        let mut next_on = [0usize; 5];
        let mut next_on_len = 0usize;
        for &r in &on_court_buf[..on_court_len] {
            let p = &players[r];
            if p.personal_fouls >= limit
                && can_sub_out_voluntary(r, &used_in, &on_court_buf[..on_court_len], &used_out)
            {
                if let Some(in_r) =
                    pick_best_bench(6, on_court_count < 5, false, Some(limit), &used_in)
                {
                    if players[in_r].personal_fouls < limit {
                        used_in[in_r] = true;
                        used_out[r] = true;
                        subs.push(r as u8, in_r as u8, 2); // P2 = tier 2
                        next_on[next_on_len] = in_r;
                        next_on_len += 1;
                        continue;
                    }
                }
            }
            next_on[next_on_len] = r;
            next_on_len += 1;
        }
        on_court_buf = next_on;
        on_court_len = next_on_len;
    }

    // P3: Stamina fatigue or garbage time
    let is_clutch_close = quarter >= 4 && game_clock_ds <= 3000 && score_diff.unsigned_abs() <= 8;
    let derived_closing_ranks: Option<[u8; 5]> = defense_gameplan
        .and_then(|strategy| strategy.closing_lineup_ranks)
        .or_else(|| {
            if !is_clutch_close
                || roster_len < 5
                || defense_gameplan.is_some_and(|s| !s.possession_platoons.is_empty())
            {
                return None;
            }
            // Default closing five: return the team's starting five (ranks 0..5)
            // ordered by public clutch-closer score so top closers re-enter first.
            let mut out = [0u8, 1, 2, 3, 4];
            for i in 0..5 {
                let mut best_j = i;
                let mut best_score =
                    crate::tactics::compute_closer_score(&team_snap.players[usize::from(out[i])]);
                for (j, &rank_j) in out.iter().enumerate().skip(i + 1) {
                    let sc = crate::tactics::compute_closer_score(
                        &team_snap.players[usize::from(rank_j)],
                    );
                    if sc > best_score {
                        best_score = sc;
                        best_j = j;
                    }
                }
                out.swap(i, best_j);
            }
            Some(out)
        });
    let is_garbage = quarter >= 4
        && score_diff.unsigned_abs()
            >= (tunables.coach.garbage_time_abs_diff_and_clock_ds[0] as u32)
        && game_clock_ds <= tunables.coach.garbage_time_abs_diff_and_clock_ds[1];
    let mut next_on = [0usize; 5];
    let mut next_on_len = 0usize;
    for &r in &on_court_buf[..on_court_len] {
        let p = &players[r];
        let rank = r.saturating_sub(team_offset);
        let protect_clutch_closer = is_clutch_close
            && derived_closing_ranks.is_some_and(|ranks| ranks.contains(&(rank as u8)));
        let sub_out_floor = if protect_clutch_closer {
            (tunables.coach.rotation_sub_out_stamina - 12.0).max(32.0)
        } else {
            tunables.coach.rotation_sub_out_stamina
        };
        let fatigued = p.cumulative_stamina < sub_out_floor;
        let garbage_rest_starter = is_garbage && rank < 5;
        if (fatigued || garbage_rest_starter)
            && can_sub_out_voluntary(r, &used_in, &on_court_buf[..on_court_len], &used_out)
        {
            if let Some(in_r) = pick_best_bench(2, on_court_count < 5, is_garbage, None, &used_in) {
                let in_rank = in_r.saturating_sub(team_offset);
                let threshold = if is_garbage {
                    50.0
                } else {
                    tunables.coach.rotation_sub_in_stamina
                };
                let fresher_enough = players[in_r].cumulative_stamina > p.cumulative_stamina + 8.0;
                let allow_sub = if garbage_rest_starter {
                    in_rank >= 5 || (fatigued && fresher_enough)
                } else {
                    fresher_enough
                };
                if players[in_r].cumulative_stamina >= threshold && allow_sub {
                    used_in[in_r] = true;
                    used_out[r] = true;
                    subs.push(r as u8, in_r as u8, 3); // P3 = tier 3
                    next_on[next_on_len] = in_r;
                    next_on_len += 1;
                    continue;
                }
            }
        }
        next_on[next_on_len] = r;
        next_on_len += 1;
    }
    on_court_buf = next_on;
    on_court_len = next_on_len;

    // P4: Late-game closing lineup takes sole precedence over `rotation_script`
    // during the final 2 min (for configured closing five) or Q4/OT clutch close
    // window (last 5 min, margin <= 8), preventing thrashing against bench stints.
    let closing_window_active = (quarter >= 4 && game_clock_ds <= 1200) || is_clutch_close;
    let closing_stamina_floor = if is_clutch_close {
        (tunables.coach.rotation_sub_in_stamina - 15.0).max(45.0)
    } else {
        tunables.coach.rotation_sub_in_stamina
    };
    if let Some(closing_ranks) = derived_closing_ranks.filter(|_| closing_window_active) {
        for target_rank in closing_ranks {
            let rank = usize::from(target_rank);
            if rank >= roster_len {
                continue;
            }
            let target_r = team_offset + rank;
            if players[target_r].on_court_slot.is_some()
                || used_in[target_r]
                || !is_player_eligible_for_sub_in(
                    &players[target_r],
                    ruleset,
                    on_court_count,
                    false,
                )
                || players[target_r].cumulative_stamina < closing_stamina_floor
            {
                continue;
            }
            if let Some(out_pos) = on_court_buf[..on_court_len].iter().position(|&r| {
                let out_rank = r.saturating_sub(team_offset);
                !closing_ranks.contains(&(out_rank as u8))
                    && can_sub_out_voluntary(r, &used_in, &on_court_buf[..on_court_len], &used_out)
            }) {
                let out_r = on_court_buf[out_pos];
                on_court_buf[out_pos] = target_r;
                used_in[target_r] = true;
                used_out[out_r] = true;
                subs.push(out_r as u8, target_r as u8, 4);
            }
        }
    } else {
        // P4: Rotation script window matching (skipped when closing lineup owns P4)
        let q_bit: u8 = if quarter <= 4 {
            1u8 << (quarter - 1)
        } else {
            1u8 << 4
        };
        if let Some(stint) = rotation_script.stints.iter().find(|s| {
            (s.quarter_mask & q_bit) != 0
                && game_clock_ds <= s.start_game_clock_ds
                && game_clock_ds >= s.end_game_clock_ds
        }) {
            for &target_rank in &stint.target_lineup_ranks {
                if (target_rank as usize) >= roster_len {
                    continue;
                }
                let target_r = team_offset + (target_rank as usize);
                if players[target_r].on_court_slot.is_some()
                    || used_in[target_r]
                    || !is_player_eligible_for_sub_in(
                        &players[target_r],
                        ruleset,
                        on_court_count,
                        false,
                    )
                    || players[target_r].cumulative_stamina < tunables.coach.rotation_sub_in_stamina
                {
                    continue;
                }
                // Find a non-target voluntary player on court to sub out
                if let Some(out_pos) = on_court_buf[..on_court_len].iter().position(|&r| {
                    let rank = r - team_offset;
                    !stint.target_lineup_ranks.contains(&(rank as u8))
                        && can_sub_out_voluntary(
                            r,
                            &used_in,
                            &on_court_buf[..on_court_len],
                            &used_out,
                        )
                }) {
                    let out_r = on_court_buf[out_pos];
                    on_court_buf[out_pos] = target_r;
                    used_in[target_r] = true;
                    used_out[out_r] = true;
                    subs.push(out_r as u8, target_r as u8, 4); // P4 = tier 4
                }
            }
        } else if rotation_script.stints.is_empty()
            && !is_garbage
            && quarter == 3
            && u32::from(game_clock_ds) >= u32::from(ruleset.clocks.quarter_sec) * 10
        {
            // 下半场开场（Q3 12:00.0）无自定义轮换脚本时，恢复健康且体能充足的首发五虎
            let q3_foul_limit = foul_thresholds[2];
            for rank in 0..5.min(roster_len) {
                let target_r = team_offset + rank;
                if players[target_r].on_court_slot.is_some()
                    || used_in[target_r]
                    || players[target_r].personal_fouls >= q3_foul_limit
                    || !is_player_eligible_for_sub_in(
                        &players[target_r],
                        ruleset,
                        on_court_count,
                        false,
                    )
                    || players[target_r].cumulative_stamina < tunables.coach.rotation_sub_in_stamina
                {
                    continue;
                }
                if let Some(out_pos) = on_court_buf[..on_court_len].iter().position(|&r| {
                    let out_rank = r.saturating_sub(team_offset);
                    out_rank >= 5
                        && can_sub_out_voluntary(
                            r,
                            &used_in,
                            &on_court_buf[..on_court_len],
                            &used_out,
                        )
                }) {
                    let out_r = on_court_buf[out_pos];
                    on_court_buf[out_pos] = target_r;
                    used_in[target_r] = true;
                    used_out[out_r] = true;
                    subs.push(out_r as u8, target_r as u8, 4); // P4 = tier 4
                }
            }
        }
    }

    // 攻防换人 (possession-side platoons): in the clutch window, when the side
    // about to attack is known, put the configured specialist for that side on
    // the floor: the stopper when we are about to defend, the scorer when we
    // are about to attack. A P0 stint lock, a stagger partner or a FIBA reentry
    // lock still vetoes the swap, and an unknown upcoming side never platoons.
    if quarter >= 4 && game_clock_ds <= 1200 {
        if let (Some(strategy), Some(upcoming)) = (defense_gameplan, upcoming_offense) {
            let want_defender = upcoming != team_side;
            for pair in &strategy.possession_platoons {
                let off_r = team_offset + usize::from(pair[0]);
                let def_r = team_offset + usize::from(pair[1]);
                if off_r >= players.len() || def_r >= players.len() {
                    continue;
                }
                let (out_r, in_r) = match (
                    players[off_r].on_court_slot.is_some(),
                    players[def_r].on_court_slot.is_some(),
                    want_defender,
                ) {
                    (true, false, true) => (off_r, def_r),
                    (false, true, false) => (def_r, off_r),
                    _ => continue,
                };
                let in_pos = on_court_buf[..on_court_len]
                    .iter()
                    .position(|&r| r == out_r);
                if in_pos.is_none()
                    || used_in[in_r]
                    || used_out[out_r]
                    || players[in_r].cumulative_stamina < tunables.coach.rotation_sub_in_stamina
                    || !is_player_eligible_for_sub_in(
                        &players[in_r],
                        ruleset,
                        on_court_count,
                        false,
                    )
                    || !can_sub_out_voluntary(
                        out_r,
                        &used_in,
                        &on_court_buf[..on_court_len],
                        &used_out,
                    )
                {
                    continue;
                }
                on_court_buf[in_pos.unwrap_or(0)] = in_r;
                used_in[in_r] = true;
                used_out[out_r] = true;
                subs.push(out_r as u8, in_r as u8, 5);
            }
        }
    }

    // P5: Lineup functional constraints and matchup response.
    //
    // The planner only acts when the current lineup violates a configured
    // functional minimum. It swaps the on-court player whose removal costs the
    // fewest constraints for the bench player that fixes the most. When no
    // bench player helps, the constraint is treated as unsatisfiable and the
    // planner degrades gracefully instead of blocking the substitution.
    if let Some((strategy, constraints)) = defense_gameplan.and_then(|plan| {
        plan.lineup_constraints
            .as_ref()
            .map(|constraints| (plan, constraints))
    }) {
        let check = check_lineup_constraints(
            &on_court_buf[..on_court_len],
            players,
            team_snap,
            team_offset,
            constraints,
            opponent,
            quarter >= 4 && game_clock_ds <= 1200 && strategy.closing_lineup_ranks.is_some(),
        );
        if !check.is_satisfied() {
            // Rank the bench by how many constraints they would satisfy.
            let mut best: Option<(usize, u32, f64, f64, u8)> = None;
            for rank in 0..roster_len {
                let r = team_offset + rank;
                if used_in[r] {
                    continue;
                }
                let p = &players[r];
                if !p.is_present
                    || p.on_court_slot.is_some()
                    || p.ejected
                    || p.locked_out_for_game
                    || p.foul_out_seq.is_some()
                    || !matches!(p.injury_state, PlayerInjuryState::Healthy)
                {
                    continue;
                }
                if is_fiba && p.fiba_sub_reentry_lock == FibaSubReentryLock::SubbedOutCannotReenter
                {
                    continue;
                }
                let mut candidate = [0usize; 6];
                let mut candidate_len = 0usize;
                for &r in &on_court_buf[..on_court_len] {
                    candidate[candidate_len] = r;
                    candidate_len += 1;
                }
                candidate[candidate_len] = r;
                candidate_len += 1;
                let after = check_lineup_constraints(
                    &candidate[..candidate_len],
                    players,
                    team_snap,
                    team_offset,
                    constraints,
                    opponent,
                    quarter >= 4
                        && game_clock_ds <= 1200
                        && strategy.closing_lineup_ranks.is_some(),
                );
                let gained = check.violations().saturating_sub(after.violations());
                if gained == 0 {
                    continue;
                }
                let snap = &team_snap.players[rank];
                // Tie-break per §9: cumulative stamina desc, then the target
                // functional role score desc, then canonical actor id asc.
                let role_score = snap.functional.scores[6];
                let cid = canonical_actor_id(canonical_team_id, rank);
                let cand = (r, gained, p.cumulative_stamina, role_score, cid);
                let better = match best {
                    None => true,
                    Some(b) => {
                        cand.1 > b.1
                            || (cand.1 == b.1 && cand.2 > b.2)
                            || (cand.1 == b.1 && cand.2 == b.2 && cand.3 > b.3)
                            || (cand.1 == b.1 && cand.2 == b.2 && cand.3 == b.3 && cand.4 < b.4)
                    }
                };
                if better {
                    best = Some(cand);
                }
            }
            if let Some((in_r, _, _, _, _)) = best {
                // Sub out the on-court player whose removal costs the least.
                let mut worst: Option<(usize, u32)> = None;
                for &r in &on_court_buf[..on_court_len] {
                    if !can_sub_out_voluntary(r, &used_in, &on_court_buf[..on_court_len], &used_out)
                    {
                        continue;
                    }
                    let mut candidate = [0usize; 6];
                    let mut candidate_len = 0usize;
                    for &x in &on_court_buf[..on_court_len] {
                        if x == r {
                            continue;
                        }
                        candidate[candidate_len] = x;
                        candidate_len += 1;
                    }
                    candidate[candidate_len] = in_r;
                    candidate_len += 1;
                    let after = check_lineup_constraints(
                        &candidate[..candidate_len],
                        players,
                        team_snap,
                        team_offset,
                        constraints,
                        opponent,
                        quarter >= 4
                            && game_clock_ds <= 1200
                            && strategy.closing_lineup_ranks.is_some(),
                    );
                    let lost = check.violations().saturating_sub(after.violations());
                    if worst.is_none_or(|(_, best_lost)| lost < best_lost) {
                        worst = Some((r, lost));
                    }
                }
                if let Some((out_r, _)) = worst {
                    // P5 is the lowest-priority tier and runs last, so the
                    // bench slot it consumes does not need to be marked.
                    subs.push(out_r as u8, in_r as u8, 5); // P5 = tier 5
                }
            }
        }
    }

    let _ = team_side;
    subs
}

/// Clock and game-situation inputs for [`update_clutch_coaching_flags`].
pub struct ClutchCoachingContext<'a> {
    pub opp_score: u16,
    pub opp_in_bonus_on_next_foul: bool,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub shot_clock_ds: Option<u16>,
    pub policy: IntentionalFoulPolicy,
    pub foul_up_three_policy: FoulUpThreePolicy,
    pub tunables: &'a EngineTunables,
}

/// Update clutch intentional foul & foul-up-3 coaching flags (§9).
pub fn update_clutch_coaching_flags(
    team_state: &mut TeamRuntimeState,
    ctx: ClutchCoachingContext<'_>,
) -> bool {
    let ClutchCoachingContext {
        opp_score,
        opp_in_bonus_on_next_foul,
        quarter,
        game_clock_ds,
        shot_clock_ds,
        policy,
        foul_up_three_policy,
        tunables,
    } = ctx;
    let diff = (team_state.score_on_court as i32) - (opp_score as i32);
    let [min_def, max_def] = tunables.coach.intentional_foul_deficit_min_max;
    let margin_ok = shot_clock_ds.is_none_or(|sc| {
        game_clock_ds <= sc.saturating_add(tunables.coach.intentional_foul_clock_margin_ds)
    });
    team_state.intentional_foul_mode = match policy {
        IntentionalFoulPolicy::Disabled => false,
        IntentionalFoulPolicy::ForceEnabled => true,
        IntentionalFoulPolicy::Auto => {
            quarter >= 4
                && diff < 0
                && diff.unsigned_abs() >= (min_def as u32)
                && diff.unsigned_abs() <= (max_def as u32)
                && margin_ok
        }
    };

    let foul_up_three_active = matches!(foul_up_three_policy, FoulUpThreePolicy::Under6sIfBonus)
        && quarter >= 4
        && diff == 3
        && game_clock_ds <= tunables.coach.foul_up_three_max_clock_ds
        && opp_in_bonus_on_next_foul;

    team_state.intentional_foul_mode || foul_up_three_active
}

#[cfg(test)]
mod m46_rotation_priority_tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::SimulationEngine;
    use crate::model::NullSimSink;

    #[test]
    fn m46_rested_starter_beats_100pct_deep_bench_and_q3_restores_starters() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            42,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
        // Put bench rank 5 on court in place of starter rank 4, and fatigue starter rank 0
        eng.state.team_states[0].active_lineup_slots[4] = 5;
        eng.state.players[4].on_court_slot = None;
        eng.state.players[5].on_court_slot = Some(4);
        // Starter rank 4 is rested (90.0 >= 84.0), while deep bench rank 9..11 are at 100.0
        eng.state.players[4].cumulative_stamina = 90.0;
        eng.state.players[0].cumulative_stamina = 50.0; // fatigued starter 0 -> P3 sub out
        eng.state.players[0].stint_lock_remaining_live_ticks = 0;

        let subs = plan_ai_substitutions(&SubstitutionPlanContext {
            team_side: CommandSide::Home,
            team_offset: 0,
            team_snap: &eng.teams[0],
            team_state: &eng.state.team_states[0],
            opp_score: eng.state.team_states[1].score_on_court,
            players: &eng.state.players,
            quarter: 2,
            game_clock_ds: 3000,
            ruleset: &eng.ruleset,
            tunables: &eng.tunables,
            canonical_team_id: eng.canonical_team_ids[0],
            defense_gameplan: None,
            rotation_script: None,
            opponent: None,
            upcoming_offense: None,
        });
        assert!(
            subs.iter()
                .any(|&(out_r, in_r, tier)| out_r == 0 && in_r == 4 && tier == 3),
            "rested starter rank 4 (stamina=90) must enter over 100% deep bench, got {subs:?}"
        );

        // At Q3 12:00.0 with no rotation_script, rested starter 4 replaces bench player 5
        eng.state.players[0].cumulative_stamina = 95.0;
        eng.state.players[5].stint_lock_remaining_live_ticks = 0;
        let q3_subs = plan_ai_substitutions(&SubstitutionPlanContext {
            team_side: CommandSide::Home,
            team_offset: 0,
            team_snap: &eng.teams[0],
            team_state: &eng.state.team_states[0],
            opp_score: eng.state.team_states[1].score_on_court,
            players: &eng.state.players,
            quarter: 3,
            game_clock_ds: 7200,
            ruleset: &eng.ruleset,
            tunables: &eng.tunables,
            canonical_team_id: eng.canonical_team_ids[0],
            defense_gameplan: None,
            rotation_script: None,
            opponent: None,
            upcoming_offense: None,
        });
        assert!(
            q3_subs
                .iter()
                .any(|&(out_r, in_r, tier)| out_r == 5 && in_r == 4 && tier == 4),
            "Q3 12:00.0 must restore rested starter 4 over bench player 5, got {q3_subs:?}"
        );

        // P2 foul-trouble protection must skip a foul-troubled starter on bench and pick a clean bench player
        eng.state.players[0].personal_fouls = 3; // Q1 limit is 2 -> triggers P2
        eng.state.players[0].stint_lock_remaining_live_ticks = 0;
        eng.state.players[4].personal_fouls = 3; // bench starter 4 is ALSO in foul trouble
        eng.state.players[4].cumulative_stamina = 98.0;
        let p2_subs = plan_ai_substitutions(&SubstitutionPlanContext {
            team_side: CommandSide::Home,
            team_offset: 0,
            team_snap: &eng.teams[0],
            team_state: &eng.state.team_states[0],
            opp_score: eng.state.team_states[1].score_on_court,
            players: &eng.state.players,
            quarter: 1,
            game_clock_ds: 3000,
            ruleset: &eng.ruleset,
            tunables: &eng.tunables,
            canonical_team_id: eng.canonical_team_ids[0],
            defense_gameplan: None,
            rotation_script: None,
            opponent: None,
            upcoming_offense: None,
        });
        assert!(
            p2_subs.iter().any(|&(out_r, in_r, tier)| out_r == 0 && in_r >= 5 && tier == 2),
            "P2 foul-trouble must skip foul-troubled bench starter 4 and sub in a clean bench player, got {p2_subs:?}"
        );

        // Garbage time (Q4 blowout) must prefer bench players (rank >= 5) over starters
        eng.state.players[0].personal_fouls = 0;
        eng.state.players[4].personal_fouls = 0;
        eng.state.team_states[0].score_on_court = 120;
        eng.state.team_states[1].score_on_court = 90;
        let garb_subs = plan_ai_substitutions(&SubstitutionPlanContext {
            team_side: CommandSide::Home,
            team_offset: 0,
            team_snap: &eng.teams[0],
            team_state: &eng.state.team_states[0],
            opp_score: eng.state.team_states[1].score_on_court,
            players: &eng.state.players,
            quarter: 4,
            game_clock_ds: 1200,
            ruleset: &eng.ruleset,
            tunables: &eng.tunables,
            canonical_team_id: eng.canonical_team_ids[0],
            defense_gameplan: None,
            rotation_script: None,
            opponent: None,
            upcoming_offense: None,
        });
        assert!(
            garb_subs.iter().any(|&(out_r, in_r, tier)| out_r < 5 && in_r >= 5 && tier == 3),
            "Garbage time must sub in bench players (rank >= 5) over rested starter 4, got {garb_subs:?}"
        );
    }

    #[test]
    fn biomechanical_stamina_is_continuous_taxes_def_slide_cuts_jumps_mass_and_symmetric_contact() {
        let spec = crate::test_common::make_init_spec(42);
        let tunables = EngineTunables::default();
        let base_snap = spec.home_team.players[0].clone();
        let make_snap = |weight_kg: f64, stamina: u8| {
            let mut s = base_snap.clone();
            s.physical.weight_kg = weight_kg;
            s.attributes[AttrIdx::TopSpeed] = 65;
            s.attributes[AttrIdx::StaminaRating] = stamina;
            s
        };
        let snap = make_snap(98.0, 80);
        let max_spd = crate::world_physics::offball_speed_mps_with_bounds(
            snap.attributes[AttrIdx::TopSpeed],
            tunables.physics.max_offball_speed_min_max_m_s,
        );
        let u_cp = tunables.stamina.burst_drain_speed_trigger_u;

        // 1) C0 continuity across critical power u_cp (no 5.88%/s cliff)
        let mut p_below = PlayerRuntimeState {
            cumulative_stamina: 90.0,
            burst_energy: 80.0,
            vx_m_s: max_spd * (u_cp - 1e-4),
            facing_rad: 0.0,
            ..Default::default()
        };
        let mut p_above = PlayerRuntimeState {
            vx_m_s: max_spd * (u_cp + 1e-4),
            ..p_below
        };
        update_stamina_live_tick(&mut p_below, &snap, true, StaminaTickKinematics::default(), &tunables);
        update_stamina_live_tick(&mut p_above, &snap, true, StaminaTickKinematics::default(), &tunables);
        assert!(
            (p_below.burst_energy - p_above.burst_energy).abs() < 1e-3,
            "W'-balance must be continuous across u_cp: below={} vs above={}",
            p_below.burst_energy,
            p_above.burst_energy
        );

        // 2) Max lateral DefSlide (u=0.62) drains burst_energy rather than recovering, and costs more than forward jog at same speed
        let slide_spd = max_spd * 0.62;
        let mut p_slide = PlayerRuntimeState {
            cumulative_stamina: 95.0,
            burst_energy: 85.0,
            vx_m_s: 0.0,
            vy_m_s: slide_spd,
            facing_rad: 0.0, // facing perpendicular to velocity = pure lateral slide
            action_state: PlayerActionState::DefSlide,
            ..Default::default()
        };
        let mut p_jog = PlayerRuntimeState {
            vx_m_s: slide_spd,
            vy_m_s: 0.0,
            facing_rad: 0.0, // forward jog at exact same speed
            action_state: PlayerActionState::Jog,
            ..p_slide
        };
        update_stamina_live_tick(&mut p_slide, &snap, true, StaminaTickKinematics::default(), &tunables);
        update_stamina_live_tick(&mut p_jog, &snap, true, StaminaTickKinematics::default(), &tunables);
        assert!(
            p_slide.burst_energy < 85.0,
            "max-effort lateral DefSlide must drain acute burst energy, got {}",
            p_slide.burst_energy
        );
        assert!(
            p_slide.burst_energy < p_jog.burst_energy,
            "DefSlide must cost more energy than forward jog at identical speed: slide={} vs jog={}",
            p_slide.burst_energy,
            p_jog.burst_energy
        );

        // 3) Hard acceleration / cut work drains strictly more than steady cruising at same speed
        let mut p_cut = PlayerRuntimeState {
            cumulative_stamina: 95.0,
            burst_energy: 85.0,
            vx_m_s: 5.8,
            facing_rad: 0.0,
            ..Default::default()
        };
        let mut p_cruise = p_cut;
        update_stamina_live_tick(
            &mut p_cut,
            &snap,
            true,
            StaminaTickKinematics {
                prev_vel_xyz: [5.0, 0.0, 0.0],
                has_prev_vel: true,
                ..Default::default()
            },
            &tunables,
        );
        update_stamina_live_tick(
            &mut p_cruise,
            &snap,
            true,
            StaminaTickKinematics {
                prev_vel_xyz: [5.8, 0.0, 0.0],
                has_prev_vel: true,
                ..Default::default()
            },
            &tunables,
        );
        assert!(
            p_cut.burst_energy < p_cruise.burst_energy,
            "accelerating/cutting must drain strictly more than steady cruising: cut={} vs cruise={}",
            p_cut.burst_energy,
            p_cruise.burst_energy
        );

        // 4) Vertical jump takeoff (mgh) drains acute burst energy even from standstill
        let mut p_jump = PlayerRuntimeState {
            cumulative_stamina: 95.0,
            burst_energy: 95.0,
            vz_m_s: 4.1,
            ..Default::default()
        };
        let mut p_idle = PlayerRuntimeState {
            vz_m_s: 0.0,
            ..p_jump
        };
        update_stamina_live_tick(
            &mut p_jump,
            &snap,
            true,
            StaminaTickKinematics {
                prev_vel_xyz: [0.0, 0.0, 0.0],
                has_prev_vel: true,
                ..Default::default()
            },
            &tunables,
        );
        update_stamina_live_tick(
            &mut p_idle,
            &snap,
            true,
            StaminaTickKinematics {
                prev_vel_xyz: [0.0, 0.0, 0.0],
                has_prev_vel: true,
                ..Default::default()
            },
            &tunables,
        );
        assert!(
            p_jump.burst_energy < p_idle.burst_energy - 0.8,
            "max-vertical jump takeoff must drain real mgh energy: jump={} vs idle={}",
            p_jump.burst_energy,
            p_idle.burst_energy
        );

        // 5) Body mass scaling: heavier player pays more energy for identical sprint/jump
        let snap_heavy = make_snap(118.0, 80);
        let snap_light = make_snap(84.0, 80);
        let mut p_heavy = PlayerRuntimeState {
            cumulative_stamina: 95.0,
            burst_energy: 95.0,
            vx_m_s: 7.2,
            facing_rad: 0.0,
            ..Default::default()
        };
        let mut p_light = p_heavy;
        update_stamina_live_tick(&mut p_heavy, &snap_heavy, true, StaminaTickKinematics::default(), &tunables);
        update_stamina_live_tick(&mut p_light, &snap_light, true, StaminaTickKinematics::default(), &tunables);
        assert!(
            p_heavy.burst_energy < p_light.burst_energy,
            "heavier frame must spend more energy at identical sprint speed: heavy={} vs light={}",
            p_heavy.burst_energy,
            p_light.burst_energy
        );
    }
}
