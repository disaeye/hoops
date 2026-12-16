// 进攻回合启动与剧本选择：开回合选剧本、转换快攻路线、界外球落位与错位/掩护阅读。

use crate::engine::SimulationEngine;
use crate::execution_hooks::{self, transition_window_ticks};
use crate::intent_state::SwitchIsoState;
use crate::model::FollowPlayTarget;
use crate::rng::Philox4x32_10;
use crate::{commands::*, config_ir::*, enums::*, state::*};

/// The shot-clock window in which the ATO quick-three play is favoured.
pub const ATO_SELECTION_MAX_SHOT_CLOCK_DS: u16 = 105;

/// The play id that the ATO window favours.
pub const ATO_PLAY_ID: &str = "ato_quick_three";

/// Multiplier applied to the ATO play weight inside the ATO window.
pub const ATO_WEIGHT_MULTIPLIER: f64 = 2.8;

/// Whether the ATO (after-time-out) window is open for a new possession.
///
/// The window opens on a short shot clock or on an ATO inbound.
pub fn ato_window_is_open(shot_clock_ds: u16, is_ato_inbound: bool) -> bool {
    shot_clock_ds <= ATO_SELECTION_MAX_SHOT_CLOCK_DS || is_ato_inbound
}

pub(in crate::engine) fn select_initial_play(
    playbooks: &[CompiledPlaybook],
    weights: &[(String, f64)],
    default_play: PlayId,
) -> PlayId {
    for (id, weight) in weights {
        if *weight > 0.0 {
            if let Some(play) = playbooks.iter().find(|play| play.play_id.as_str() == id) {
                return play.play_id;
            }
        }
    }
    default_play
}

/// Select the offensive play for a new possession.
///
/// The selection is a deterministic weighted draw over the compiled playbooks.
/// Inside the ATO window (a short shot clock or an ATO inbound) the quick-three
/// ATO play is weighted up so it is actually run; otherwise the previous play
/// is damped to avoid immediate repetition.
pub fn select_offensive_play(
    playbooks: &[CompiledPlaybook],
    play_weights: &[(String, f64)],
    previous_play: PlayId,
    shot_clock_ds: u16,
    is_ato_window: bool,
    unit_sample: f64,
) -> PlayId {
    let weight_for = |pb: &CompiledPlaybook, fallback: bool| -> f64 {
        if !fallback && shot_clock_ds < pb.min_shot_clock_ds {
            return 0.0;
        }
        let base_w = play_weights
            .iter()
            .find(|(pid, _)| pid == pb.play_id.as_str())
            .map(|(_, w)| *w)
            .unwrap_or(if fallback || play_weights.is_empty() {
                0.1
            } else {
                0.0
            });
        if fallback {
            let w = base_w.max(0.01);
            if pb.play_id == previous_play && playbooks.len() > 1 {
                w * 0.4
            } else {
                w
            }
        } else if base_w > 0.0 {
            if is_ato_window && pb.play_id.as_str() == ATO_PLAY_ID {
                base_w * ATO_WEIGHT_MULTIPLIER
            } else if pb.play_id == previous_play {
                base_w * 0.35
            } else {
                base_w
            }
        } else {
            0.0
        }
    };

    let mut total_w = playbooks
        .iter()
        .map(|pb| weight_for(pb, false))
        .sum::<f64>();
    let fallback = total_w <= 0.0;
    if fallback {
        total_w = playbooks.iter().map(|pb| weight_for(pb, true)).sum();
    }
    let mut chosen = playbooks[0].play_id;
    if total_w > 0.0 {
        let target = unit_sample.clamp(0.0, 1.0) * total_w;
        let mut acc = 0.0;
        for pb in playbooks {
            let weight = weight_for(pb, fallback);
            if weight <= 0.0 {
                continue;
            }
            acc += weight;
            if target <= acc {
                chosen = pb.play_id;
                break;
            }
        }
    }
    chosen
}

impl SimulationEngine {
    /// ARCH §5.3 uses 14 cm as the mismatch (错位) height difference.
    pub const SWITCH_ISO_HEIGHT_DELTA_CM: f64 = 14.0;
    /// A defender within this distance of the handler counts as the on-ball guard.
    pub const SWITCH_ISO_GUARD_DIST_M: f64 = 2.0;
    /// The window in which the handler keeps attacking the switch (4 s).
    pub const SWITCH_ISO_MAX_TICKS: u8 = 40;
    /// Bounded value added to the handler's own Drive (小打大) or Shoot (大打小) options
    /// while the isolation window is open; `FollowPlay` is unavailable during the window.
    pub const SWITCH_ISO_EPV_BONUS: f64 = 0.10;

    /// Track the handler's on-ball guard and open a `SwitchIso` window when a recent screen
    /// ends with a new guard at least [`Self::SWITCH_ISO_HEIGHT_DELTA_CM`] taller or shorter
    /// than the handler. Runs on every handler tick before any cadence gate. Returns whether
    /// a window is open after this tick.
    pub(in crate::engine) fn update_switch_iso(
        st: &mut SwitchIsoState,
        state: &GameState,
        teams: &[CompiledTeamSnapshot; 2],
        off_idx: usize,
        owner_r: u8,
        guard_probe: (u8, f64),
    ) -> bool {
        let def_idx = 1 - off_idx;
        let (nearest_def_r, min_def_d) = guard_probe;
        let possession = state.possession_id;
        if st.possession != possession || st.handler != Some(owner_r) {
            *st = SwitchIsoState {
                possession,
                handler: Some(owner_r),
                ..SwitchIsoState::default()
            };
        }
        let guard_now = (nearest_def_r != ROSTER_IDX_NONE
            && min_def_d <= Self::SWITCH_ISO_GUARD_DIST_M)
            .then_some(nearest_def_r);
        if st.ticks_left > 0 {
            if guard_now == st.guard {
                st.ticks_left -= 1;
            } else {
                st.ticks_left = 0;
            }
        }
        let screen_recent =
            state.screen_ready_ticks[off_idx] > 0 || state.play_screen_contact_ds[off_idx] > 0;
        if state.ball_in_frontcourt && screen_recent {
            if let (Some(prev), Some(now)) = (st.prev_guard, guard_now) {
                if prev != now && st.ticks_left == 0 {
                    let h_now = teams[def_idx].players[(now as usize) % 15]
                        .physical
                        .height_cm;
                    let h_handler = teams[off_idx].players[(owner_r as usize) % 15]
                        .physical
                        .height_cm;
                    // The mismatch is between the handler and the new guard, not between
                    // the two guards: a same-size helper taking over closes the window.
                    if (h_handler - h_now).abs() >= Self::SWITCH_ISO_HEIGHT_DELTA_CM {
                        st.ticks_left = Self::SWITCH_ISO_MAX_TICKS;
                        st.small_vs_big = h_handler < h_now;
                        st.guard = Some(now);
                    }
                }
            }
        }
        st.prev_guard = guard_now;
        st.ticks_left > 0
    }

    /// Reflect a `SwitchIso` window on the documented read marker (ARCH §5.2), withdrawing
    /// only a marker this window wrote itself.
    pub(super) fn flag_switch_iso_read(st: &mut SwitchIsoState, branch: &mut u8) {
        if st.ticks_left > 0 {
            *branch = 5;
            st.flagged = true;
        } else if st.flagged {
            *branch = 0;
            st.flagged = false;
        }
    }

    /// Value bonus for the handler's own option under an active `SwitchIso` window whose
    /// mismatched guard is still the nearest defender; zero otherwise.
    pub(in crate::engine) fn switch_iso_bonus(
        &self,
        off_idx: usize,
        nearest_def_r: u8,
        small_vs_big_option: bool,
    ) -> f64 {
        let st = self.intent.switch_iso[off_idx];
        let active = st.ticks_left > 0 && st.guard == Some(nearest_def_r);
        if active && st.small_vs_big == small_vs_big_option {
            Self::SWITCH_ISO_EPV_BONUS
        } else {
            0.0
        }
    }

    /// Open-look Shoot bonus. A recent pass alone earns it, even for a pull-up after dribbling.
    /// Restricting quick look to catch-and-shoot brought 3PA into band in prior checks, but pushed
    /// FTR/TOV/PPG out of target; tracked in `docs/CODE_ISSUES.md` (`ISS-008`).
    pub const SCREEN_OPEN_BONUS: f64 = 0.30;
    pub const SCREEN_OPEN_DROP_SHOOTER_BONUS: f64 = 0.36;
    pub const QUICK_LOOK_MAX_PASS_AGE_TICKS: u32 = 14;

    pub(in crate::engine) fn screen_open_bonus(
        open_look: bool,
        in_backcourt: bool,
        has_screen_advantage: bool,
        screen_ready: bool,
        pass_age: u32,
        catch_and_shoot: bool,
        drop_and_shooter: bool,
    ) -> f64 {
        // `catch_and_shoot` is part of the signature so the measured variant can be re-adopted
        // without touching the call site; it does not gate the quick look today.
        let _ = catch_and_shoot;
        let quick_look = pass_age <= Self::QUICK_LOOK_MAX_PASS_AGE_TICKS;
        if in_backcourt || !open_look || !(has_screen_advantage || screen_ready || quick_look) {
            return 0.0;
        }
        if (has_screen_advantage || screen_ready) && drop_and_shooter {
            Self::SCREEN_OPEN_DROP_SHOOTER_BONUS
        } else {
            Self::SCREEN_OPEN_BONUS
        }
    }

    fn make_transition_lanes(&self, off: usize, handler: usize) -> TransitionLanes {
        let lineup = self.state.team_states[off].active_lineup_slots;
        let dir = crate::rules::attack_direction(self.state.quarter, off);
        let player = |slot: usize| self.state.players[usize::from(lineup[slot])];
        let mut runners = [usize::MAX; 4];
        let mut count = 0;
        for (slot, roster) in lineup.into_iter().enumerate() {
            if roster != ROSTER_IDX_NONE && slot != handler {
                runners[count] = slot;
                count += 1;
            }
        }
        let mut lanes = [0xff; 5];
        lanes[handler] = 5;
        if count > 0 {
            let leading = runners[..count]
                .iter()
                .copied()
                .min_by(|&a, &b| {
                    (player(b).x_m * dir)
                        .total_cmp(&(player(a).x_m * dir))
                        .then_with(|| a.cmp(&b))
                })
                .unwrap();
            lanes[leading] = 4;
            runners[..count].sort_unstable_by(|&a, &b| {
                player(a)
                    .y_m
                    .total_cmp(&player(b).y_m)
                    .then_with(|| a.cmp(&b))
            });
            let mut rem = [usize::MAX; 3];
            let mut rem_count = 0usize;
            for &slot in runners[..count].iter().filter(|&&s| s != leading) {
                rem[rem_count] = slot;
                rem_count += 1;
            }
            if rem_count == 3 {
                // Keep outer runners on their natural sidelines and place middle runner on its own side
                // (lane 3 = +corner when on +y side, lane 1 = -wing when on -y side) to avoid cross-court crowding.
                lanes[rem[0]] = 0;
                lanes[rem[1]] = if player(rem[1]).y_m >= 0.0 { 3 } else { 1 };
                lanes[rem[2]] = 2;
            } else {
                for (lane, &slot) in rem[..rem_count].iter().enumerate() {
                    lanes[slot] = lane as u8;
                }
            }
        }
        TransitionLanes {
            possession_id: self.state.possession_id,
            side: off as u8,
            lineup,
            lanes,
            rim_y_positive: player(handler).y_m < 0.0,
        }
    }

    pub(in crate::engine) fn lock_transition_lanes(&mut self, off: usize, handler: usize) {
        let lineup = self.state.team_states[off].active_lineup_slots;
        if self.state.transition_window_ds[off] == 0 || lineup[handler] == ROSTER_IDX_NONE {
            return;
        }
        if let Some(mut plan) = self.state.transition_lanes.filter(|plan| {
            Self::transition_plan_matches(plan, self.state.possession_id, off, lineup)
        }) {
            // A successful pass transfers only the two involved duties, not the whole floor.
            let old_handler = plan.lanes.iter().position(|&lane| lane == 5).unwrap();
            plan.lanes.swap(old_handler, handler);
            self.state.transition_lanes = Some(plan);
            return;
        }
        let mut plan = self.make_transition_lanes(off, handler);
        let team = self.team_policy_observation(off);
        let observation = execution_hooks::TransitionLaneObservation {
            team,
            handler_slot: handler as u8,
            positions_m: lineup.map(|r| {
                self.state
                    .players
                    .get(usize::from(r))
                    .map(|p| [p.x_m, p.y_m])
            }),
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::TransitionLaneAssignment>(team.side),
            &observation,
            &[],
            &plan.lanes,
            |lanes| Some(*lanes),
            |lanes| {
                let mut used = [false; 6];
                for (slot, (&r, &lane)) in lineup.iter().zip(lanes).enumerate() {
                    if r == ROSTER_IDX_NONE {
                        if lane != ROSTER_IDX_NONE {
                            return false;
                        }
                    } else {
                        if (lane == 5) != (slot == handler) {
                            return false;
                        }
                        let Some(taken) = used.get_mut(usize::from(lane)) else {
                            return false;
                        };
                        if *taken {
                            return false;
                        }
                        *taken = true;
                    }
                }
                lineup.iter().filter(|&&r| r != ROSTER_IDX_NONE).count() == 1 || used[4]
            },
        );
        if let Some(lanes) =
            self.accept_policy::<execution_hooks::TransitionLaneAssignment>(off, proposed)
        {
            plan.lanes = lanes;
        }
        self.state.transition_lanes = Some(plan);
    }

    fn transition_plan_matches(
        plan: &TransitionLanes,
        possession: u32,
        off: usize,
        lineup: [u8; 5],
    ) -> bool {
        plan.possession_id == possession && usize::from(plan.side) == off && plan.lineup == lineup
    }

    /// Assign from the initial live geometry, then keep the runner, lanes and ball side.
    /// Without a live lock this returns a provisional read for the inspection API.
    pub(in crate::engine) fn transition_lane_target(
        &self,
        off_idx: usize,
        p_pos: usize,
        handler_pos_idx: usize,
        handler_y: f64,
        attack_dir: f64,
        rim_xy: (f64, f64),
    ) -> (f64, f64) {
        let nav = self.geom.inbounds_nav_bounds(0.85);
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        if lineup[handler_pos_idx] == ROSTER_IDX_NONE || lineup[p_pos] == ROSTER_IDX_NONE {
            return nav.clamp(rim_xy.0 - attack_dir * 2.1, handler_y.signum() * 1.55);
        }
        let locked = self.state.transition_lanes.filter(|plan| {
            self.state.transition_window_ds[off_idx] > 0
                && Self::transition_plan_matches(plan, self.state.possession_id, off_idx, lineup)
        });
        let plan = locked.unwrap_or_else(|| self.make_transition_lanes(off_idx, handler_pos_idx));
        let designated_handler = plan.lanes.iter().position(|&lane| lane == 5).unwrap();
        let lane = if p_pos == handler_pos_idx {
            5
        } else if p_pos == designated_handler {
            plan.lanes[handler_pos_idx]
        } else {
            plan.lanes[p_pos]
        };
        let corner_x = rim_xy.0 - attack_dir * 1.15;
        let wing_x = rim_xy.0 - attack_dir * 5.4;
        let corner_y = self.geom.half_width_m - 1.15;
        let wing_y = self.geom.three_arc_radius_m * 0.80;
        let (tx, ty) = match lane {
            0 => (corner_x, -corner_y),
            1 => (wing_x, -wing_y),
            2 if locked.is_some() => {
                let handler = &self.state.players[usize::from(lineup[handler_pos_idx])];
                let depth = (handler.x_m * attack_dir + 2.8).min(wing_x * attack_dir);
                (depth * attack_dir, wing_y)
            }
            2 => (wing_x, wing_y),
            3 => (corner_x, corner_y),
            4 => (
                rim_xy.0 - attack_dir * 0.45,
                if plan.rim_y_positive { 1.85 } else { -1.85 },
            ),
            _ => (attack_dir * 4.5, handler_y.clamp(-3.2, 3.2)),
        };
        nav.clamp(tx, ty)
    }

    /// The actor's own locked transition lane, or `None` outside a committed
    /// transition. Each actor only ever sees its own lane and current target.
    pub(in crate::engine) fn transition_lane_cue(
        &self,
        off_idx: usize,
        p_pos: usize,
    ) -> Option<crate::offball::TransitionLaneCue> {
        if self.state.transition_window_ds[off_idx] == 0 {
            return None;
        }
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        if lineup[p_pos] == ROSTER_IDX_NONE {
            return None;
        }
        let plan = self.state.transition_lanes.filter(|plan| {
            Self::transition_plan_matches(plan, self.state.possession_id, off_idx, lineup)
        })?;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let handler = self
            .state
            .ball
            .owner_slot
            .or(self.state.ball.pass_ctx.map(|pass| pass.passer_slot.raw()))
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map_or(0, |slot| usize::from(slot) % 5);
        let handler_y = self
            .state
            .players
            .get(usize::from(lineup[handler]))
            .map_or(0.0, |p| p.y_m);
        // The handler carries the ball, not an off-ball lane duty.
        if p_pos == handler {
            return None;
        }
        let designated = plan.lanes.iter().position(|&lane| lane == 5)?;
        let lane = if p_pos == designated {
            plan.lanes[handler]
        } else {
            plan.lanes[p_pos]
        };
        let (x, y) =
            self.transition_lane_target(off_idx, p_pos, handler, handler_y, attack_dir, rim_xy);
        Some(crate::offball::TransitionLaneCue {
            lane,
            anchor_m: [x, y],
        })
    }

    pub(in crate::engine) fn start_offensive_possession(
        &mut self,
        off_idx: usize,
        is_ato_inbound: bool,
        is_fast_break: bool,
    ) {
        self.clear_follow_play_carry(off_idx);
        self.reset_play_lifecycle(off_idx);
        self.state.play_phase_idx[off_idx] = 0;
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.active_drive_corridor = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.state.active_drive_target_xy = [0.0, 0.0];
        self.state.pnr_read_branch[off_idx] = 0;
        self.state.xout_rotator_slot[1 - off_idx] = None;
        self.state.xout_timer_ds[1 - off_idx] = 0;
        self.assign_team_matchups_for_defense(1 - off_idx);

        let observation = self.team_policy_observation(off_idx);
        let transition = if is_fast_break {
            let handler_slot = self
                .state
                .ball
                .owner_slot
                .filter(|slot| usize::from(*slot) / 5 == off_idx)
                .map(|slot| slot % 5)
                .unwrap_or(0);
            let lineup = self.state.team_states[off_idx].active_lineup_slots;
            let handler_roster = lineup[usize::from(handler_slot)];
            let handler = self.state.players.get(usize::from(handler_roster));
            let direction = crate::rules::attack_direction(self.state.quarter, off_idx);
            let ball_progress = self.state.ball.position_m[0] * direction;
            let ahead = (0..5)
                .filter(|&slot| {
                    let roster = lineup[slot];
                    roster != ROSTER_IDX_NONE
                        && slot != usize::from(handler_slot)
                        && self.state.players[usize::from(roster)].x_m * direction
                            > ball_progress + 0.25
                })
                .count() as u8;
            let def_lineup = self.state.team_states[1 - off_idx].active_lineup_slots;
            let defenders_ahead = def_lineup
                .iter()
                .filter(|&&roster| {
                    roster != ROSTER_IDX_NONE
                        && self.state.players[usize::from(roster)].x_m * direction
                            > ball_progress + 0.25
                })
                .count() as u8;
            let nearest_defender_m = handler.map_or(0.0, |handler| {
                def_lineup
                    .iter()
                    .filter(|&&roster| roster != ROSTER_IDX_NONE)
                    .map(|&roster| {
                        let defender = &self.state.players[usize::from(roster)];
                        libm::hypot(defender.x_m - handler.x_m, defender.y_m - handler.y_m)
                    })
                    .fold(f64::INFINITY, f64::min)
            });
            let transition_observation = execution_hooks::TransitionWindowObservation {
                team: observation,
                handler_slot,
                ball_position_m: self.state.ball.position_m,
                attack_direction: direction,
                attackers_ahead_of_ball: ahead,
                defenders_ahead_of_ball: defenders_ahead,
                nearest_defender_m,
            };
            let proposal = execution_hooks::decide_without_rng(
                self.policies
                    .at::<execution_hooks::TransitionWindow>(observation.side),
                &transition_observation,
                &[],
                &(),
                |_| {
                    Some(transition_window_ticks(
                        &transition_observation,
                        self.teams[off_idx].tactics.transition_push,
                    ))
                },
                |ticks| *ticks == 0 || (14..=48).contains(ticks),
            );
            self.accept_policy::<execution_hooks::TransitionWindow>(off_idx, proposal)
                .unwrap_or(0)
        } else {
            0
        };
        self.state.transition_window_ds[off_idx] = transition;
        self.state.transition_window_ds[1 - off_idx] = 0;
        self.state.transition_lanes = None;

        if self.playbooks.is_empty() {
            return;
        }

        let words = Philox4x32_10::generate(
            self.philox_key,
            [
                self.state.possession_id,
                ((self.canonical_team_ids[off_idx] as u32) << 24) | 0x0050_4C59,
                self.state.quarter as u32,
                self.state.sim_tick,
            ],
        );
        let u = Philox4x32_10::words_to_u53_low(words);
        let mirror_u = Philox4x32_10::words_to_u53_high(words);

        if let Some(pending_pid) = self.state.pending_next_play_id[off_idx].take() {
            if let Some(pb) = self.playbooks.iter().find(|p| p.play_id == pending_pid) {
                self.state.active_play_id[off_idx] = pb.play_id;
                self.state.play_mirrored[off_idx] = pb.allow_mirror && mirror_u >= 0.5;
                self.set_graph_initial_node(off_idx, pb.play_id);
                return;
            }
        }

        let sc_ds = self
            .state
            .shot_clock_ds
            .unwrap_or_else(|| self.state.game_clock_ds.min(240));
        let is_ato_window = ato_window_is_open(sc_ds, is_ato_inbound);

        let filter_by_configured_weights = !self.teams[off_idx].tactics.play_weights.is_empty()
            && self.playbooks.iter().any(|play| {
                sc_ds >= play.min_shot_clock_ds
                    && self.teams[off_idx]
                        .tactics
                        .play_weights
                        .iter()
                        .any(|(pid, w)| pid == play.play_id.as_str() && *w > 0.0)
            });

        let side = Self::policy_side(off_idx);
        let has_custom_play_call = self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::PlayCall);
        if self
            .decision_router
            .should_invoke(side, crate::decision::DecisionKind::PlayCall)
        {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("is_ato_window".to_string(), is_ato_window.to_string());
            ctx.insert("shot_clock_ds".to_string(), sc_ds.to_string());
            let legal: Vec<crate::decision::LegalAction> = self
                .playbooks
                .iter()
                .filter(|play| {
                    sc_ds >= play.min_shot_clock_ds
                        && (!filter_by_configured_weights
                            || self.teams[off_idx]
                                .tactics
                                .play_weights
                                .iter()
                                .any(|(pid, w)| pid == play.play_id.as_str() && *w > 0.0))
                })
                .map(|play| crate::decision::LegalAction {
                    id: play.play_id.as_str().to_string(),
                    label: play.play_id.as_str().to_string(),
                    description: format!(
                        "Run offensive play '{}' (min_shot_clock={}ds, mirrorable={})",
                        play.play_id.as_str(),
                        play.min_shot_clock_ds,
                        play.allow_mirror
                    ),
                    code_score: None,
                })
                .collect();
            let mut u_rng = || u;
            if let Some(chosen_id) = self.invoke_decision(
                off_idx,
                crate::decision::DecisionKind::PlayCall,
                None,
                "Select the offensive play for this possession.",
                legal,
                ctx,
                &mut u_rng,
            ) {
                if has_custom_play_call {
                    if let Some(play) = self
                        .playbooks
                        .iter()
                        .find(|p| p.play_id.as_str() == chosen_id)
                    {
                        let play_id = play.play_id;
                        let mirrored = play.allow_mirror && mirror_u >= 0.5;
                        self.state.active_play_id[off_idx] = play_id;
                        self.state.play_mirrored[off_idx] = mirrored;
                        self.set_graph_initial_node(off_idx, play_id);
                        return;
                    }
                }
            }
        }
        let policy = self
            .policies
            .at::<execution_hooks::StartPlay>(observation.side);
        let previous_play = self.state.active_play_id[off_idx];
        let mut stack_buf = [execution_hooks::PlayChoice {
            play: previous_play,
            mirrored: false,
        }; 64];
        let mut stack_len = 0usize;
        let mut heap_buf: Vec<execution_hooks::PlayChoice> = Vec::new();
        for play in self
            .playbooks
            .iter()
            .filter(|play| sc_ds >= play.min_shot_clock_ds)
        {
            for choice in [
                Some(execution_hooks::PlayChoice {
                    play: play.play_id,
                    mirrored: false,
                }),
                play.allow_mirror.then_some(execution_hooks::PlayChoice {
                    play: play.play_id,
                    mirrored: true,
                }),
            ]
            .into_iter()
            .flatten()
            {
                if heap_buf.is_empty() && stack_len < stack_buf.len() {
                    stack_buf[stack_len] = choice;
                    stack_len += 1;
                } else {
                    if heap_buf.is_empty() {
                        heap_buf.extend_from_slice(&stack_buf[..stack_len]);
                    }
                    heap_buf.push(choice);
                }
            }
        }
        let candidates: &[execution_hooks::PlayChoice] = if heap_buf.is_empty() {
            &stack_buf[..stack_len]
        } else {
            &heap_buf
        };
        let builtin_ctx = (
            &self.playbooks,
            &self.teams[off_idx].tactics.play_weights,
            previous_play,
        );
        #[cfg(test)]
        crate::engine::start_play_probe::record(
            &self.state,
            observation,
            candidates,
            sc_ds,
            is_ato_window,
        );
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            candidates,
            &builtin_ctx,
            |&(plays, weights, previous)| {
                let play = select_offensive_play(plays, weights, previous, sc_ds, is_ato_window, u);
                let mirrored = plays
                    .iter()
                    .find(|p| p.play_id == play)
                    .is_some_and(|p| p.allow_mirror && mirror_u >= 0.5);
                Some(execution_hooks::PlayChoice { play, mirrored })
            },
            |value| candidates.contains(value) || value.play == previous_play,
        );
        if let Some(chosen) = self.accept_policy::<execution_hooks::StartPlay>(off_idx, proposed) {
            self.state.active_play_id[off_idx] = chosen.play;
            self.state.play_mirrored[off_idx] = chosen.mirrored;
            self.set_graph_initial_node(off_idx, chosen.play);
        } else {
            // Retaining the current play still enters its configured initial node.
            self.set_graph_initial_node(off_idx, self.state.active_play_id[off_idx]);
        }
    }

    pub(in crate::engine) fn inbound_spot_targets(
        &self,
        inb: &InboundContext,
        attack_dir: f64,
    ) -> ((f64, f64), (f64, f64)) {
        let side_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m + 0.45),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m + 0.45,
        };
        let side_in_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m - 2.3),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m - 2.3,
        };
        let end_y = if inb.post_made_fg || inb.post_made_last_ft {
            2.3
        } else {
            -2.3
        };
        match inb.spot {
            InboundSpot::BackcourtEndline => (
                (-attack_dir * (self.geom.half_length_m + 0.45), end_y),
                (-attack_dir * (self.geom.half_length_m - 2.9), end_y * 0.35),
            ),
            InboundSpot::CenterLineExtendedOppositeTable => {
                ((0.0, side_y), (attack_dir * 1.4, side_in_y))
            }
            InboundSpot::FrontcourtSideline28ft => {
                let ix = attack_dir * (self.geom.half_length_m - 8.5344);
                ((ix, side_y), (ix + attack_dir * 1.1, side_in_y))
            }
            InboundSpot::FibaFrontcourtThrowInLine => {
                let ix = attack_dir * (self.geom.half_length_m - 8.325);
                ((ix, side_y), (ix + attack_dir * 1.0, side_in_y))
            }
            InboundSpot::FreeThrowLineExtended => {
                let ix = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m);
                ((ix, side_y), (ix + attack_dir * 1.4, side_in_y))
            }
            InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot => {
                if self.state.oob_is_endline {
                    let sign_x = if self.state.oob_spot_xy[0] >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    let mut iy = self.state.oob_spot_xy[1]
                        .clamp(-self.geom.half_width_m + 1.0, self.geom.half_width_m - 1.0);
                    if libm::fabs(iy) < 1.5 {
                        iy = if iy >= 0.0 { 1.8 } else { -1.8 };
                    }
                    let rx = sign_x * (self.geom.half_length_m - 2.4);
                    (
                        (sign_x * (self.geom.half_length_m + 0.45), iy),
                        (rx, iy * 0.65),
                    )
                } else {
                    let ix = self.state.oob_spot_xy[0].clamp(
                        -self.geom.half_length_m + 1.2,
                        self.geom.half_length_m - 1.2,
                    );
                    let receiver_x = if ix * attack_dir >= 0.0 {
                        ix + attack_dir * 1.0
                    } else {
                        ix - attack_dir * 1.0
                    };
                    ((ix, side_y), (receiver_x, side_in_y))
                }
            }
        }
    }

    pub(in crate::engine) fn preferred_handler_pos(
        &self,
        team: usize,
        excluded: Option<usize>,
    ) -> usize {
        let lineup = &self.state.team_states[team].active_lineup_slots;
        let eligible = |slot: usize| Some(slot) != excluded && lineup[slot] != ROSTER_IDX_NONE;
        let opp_idx = 1 - team;
        let on_court_snaps: [Option<&CompiledPlayerSnapshot>; 5] = core::array::from_fn(|slot| {
            let r = lineup[slot];
            if r == ROSTER_IDX_NONE {
                None
            } else {
                self.teams[team].players.get(usize::from(r) % 15)
            }
        });
        let clutch_read = crate::tactics::evaluate_clutch_hierarchy(
            self.state.quarter,
            self.state.game_clock_ds,
            self.state.team_states[team].score_on_court,
            self.state.team_states[opp_idx].score_on_court,
            &on_court_snaps,
        );
        if clutch_read.clutch_hierarchy_active {
            if let Some(closer_slot) = clutch_read.primary_closer_slot {
                let slot = usize::from(closer_slot);
                if eligible(slot) {
                    return slot;
                }
            }
        }
        for &rank in self.teams[team].tactics.primary_handlers.as_slice() {
            let roster_idx = team * 15 + usize::from(rank);
            if let Some(slot) =
                (0..5).find(|&slot| eligible(slot) && usize::from(lineup[slot]) == roster_idx)
            {
                return slot;
            }
        }
        (0..5).find(|&slot| eligible(slot)).unwrap_or(0)
    }

    #[allow(dead_code)]
    pub(in crate::engine) fn setup_deadball_inbound_formation(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        inb_xy: (f64, f64),
        recv_xy: (f64, f64),
        inbounder_pos: usize,
        receiver_pos: usize,
    ) {
        self.reset_active_player_transient_states();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let frontcourt_base = (inb_xy.0 * attack_dir) > -2.0;
        let nav_bounds = self.geom.inbounds_nav_bounds(0.65);
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let fixed = core::array::from_fn(|pos| {
            pos == inbounder_pos || pos == receiver_pos || lineup[pos] == ROSTER_IDX_NONE
        });
        let alignment =
            self.set_piece_alignment(off_idx, execution_hooks::AlignmentCue::Inbound, fixed);

        for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
            let r = lineup[p_pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let (cx, cy) = if p_pos == inbounder_pos {
                let rad = self.teams[off_idx].players[(r as usize) % 15]
                    .physical
                    .collision_radius_m();
                self.geom.playable_bounds(rad).clamp(inb_xy.0, inb_xy.1)
            } else {
                let (tx, ty) = if p_pos == receiver_pos {
                    recv_xy
                } else if frontcourt_base {
                    match formation_slot {
                        1 => (attack_dir * (self.geom.half_length_m - 1.5), -6.2),
                        2 => (attack_dir * (self.geom.half_length_m - 1.5), 6.2),
                        3 => (rim_xy.0 - attack_dir * 5.2, -3.6),
                        _ => (rim_xy.0 - attack_dir * 4.0, 2.8),
                    }
                } else {
                    match formation_slot {
                        1 => (attack_dir * 1.8, -4.2),
                        2 => (attack_dir * 1.8, 4.2),
                        3 => (attack_dir * 6.5, -3.2),
                        _ => (attack_dir * 5.0, 2.2),
                    }
                };
                nav_bounds.clamp(tx, ty)
            };
            let p = &mut self.state.players[r as usize];
            p.x_m = cx;
            p.y_m = cy;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = libm::atan2(rim_xy.1 - cy, rim_xy.0 - cx);
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
        }

        // Defense owns its private matchup plan; the offense setup only delegates
        // defender placement and never reads that plan itself.
        self.setup_defensive_inbound_formation(crate::engine::defense::InboundDefenseSetup {
            off_idx,
            def_idx,
            inb_xy,
            attack_dir,
            rim_xy,
            frontcourt_base,
            inbounder_pos,
        });
    }

    pub(in crate::engine) fn holder_can_choose_follow_play(
        &self,
        off: usize,
        handler_pos: usize,
        owner: u8,
    ) -> bool {
        let player = &self.state.players[usize::from(owner)];
        self.state.team_states[off].active_lineup_slots[handler_pos] == owner
            && player.shot_windup_ticks == 0
            && !self.player_has_pending_shot(owner)
            && !(player.action_state == PlayerActionState::Drive && player.action_timer_ds > 0)
            && matches!(
                player.footwork.dribble_status,
                DribbleStatus::LiveTripleThreat | DribbleStatus::Dribbling
            )
    }

    fn handler_play_role(&self, off: usize, handler_pos: usize) -> Option<usize> {
        self.state.slot_bindings[off].role_for_slot(handler_pos)
    }

    pub(in crate::engine) fn current_legacy_play(&self, off: usize) -> Option<&CompiledPlaybook> {
        self.playbooks
            .iter()
            .find(|play| play.play_id == self.state.active_play_id[off])
    }

    pub(in crate::engine) fn executable_follow_play_target(
        &self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
    ) -> Option<FollowPlayTarget> {
        if self.intent.play_status[off_idx].is_terminal() {
            return None;
        }
        if usize::from(owner_slot) / 5 != off_idx
            || self.state.ball.owner_slot != Some(owner_slot)
            || self.state.game_phase != GamePhase::LiveBall
            || !self.state.ball_in_frontcourt
            || self.state.transition_window_ds[off_idx] > 0
        {
            return None;
        }
        let handler_pos = usize::from(owner_slot) % 5;
        if self.state.team_states[off_idx].active_lineup_slots[handler_pos] != owner_r {
            return None;
        }
        if !self.holder_can_choose_follow_play(off_idx, handler_pos, owner_r) {
            return None;
        }
        let role = self.handler_play_role(off_idx, handler_pos)?;
        if let Some(graph) = self.active_play_graph(off_idx) {
            let node = self.active_play_graph_node(off_idx)?;
            let action = node.actions[role];
            // These are already-defined on-ball play actions with an executable
            // path for the current holder; static spacing/screen duties are not
            // proof that choosing FollowPlay does any work for the handler.
            if matches!(
                action.action_kind,
                PlayActionKindV2::DribbleHold
                    | PlayActionKindV2::RollToRim
                    | PlayActionKindV2::Dho
                    | PlayActionKindV2::FakeDhoKeep
            ) && graph
                .nodes
                .iter()
                .any(|candidate| candidate.node_id == node.node_id)
            {
                return Some(FollowPlayTarget {
                    play_id: graph.play_id,
                    phase_idx: node.node_id,
                    handler_role: role as u8,
                    handler_action_kind: action.action_kind as u8,
                    task_role: role as u8,
                    task_action_kind: action.action_kind as u8,
                });
            }
            return None;
        }
        let play = self.current_legacy_play(off_idx)?;
        let phase = play
            .phases
            .get(usize::from(self.state.play_phase_idx[off_idx]))?;
        let action = phase.actions[role].0;
        if matches!(
            action,
            x if x == PlayActionKindV2::DribbleHold as u8
                || x == PlayActionKindV2::RollToRim as u8
                || x == PlayActionKindV2::Dho as u8
        ) {
            Some(FollowPlayTarget {
                play_id: play.play_id,
                phase_idx: self.state.play_phase_idx[off_idx],
                handler_role: role as u8,
                handler_action_kind: action,
                task_role: role as u8,
                task_action_kind: action,
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod offensive_play_selection_tests {
    use super::select_offensive_play;
    use crate::test_common::make_playbook;
    use crate::PlayId;

    fn fixture() -> (Vec<crate::CompiledPlaybook>, Vec<(String, f64)>) {
        let ids = [
            "spread_pnr",
            "five_out_delay",
            "horns_flare",
            "spain_pnr",
            "ato_quick_three",
        ];
        let weights = [0.35, 0.30, 0.20, 0.10, 0.05];
        (
            ids.iter().map(|id| make_playbook(id)).collect(),
            ids.iter()
                .zip(weights)
                .map(|(id, w)| ((*id).to_owned(), w))
                .collect(),
        )
    }

    #[test]
    fn boston_style_weights_have_exact_repeat_discount_and_cdf() {
        let (plays, weights) = fixture();
        let previous = PlayId::new("spread_pnr").unwrap();
        let expected = [0.1225, 0.30, 0.20, 0.10, 0.05];
        let total: f64 = expected.iter().sum();
        let probabilities = expected.map(|w| w / total);
        for (i, p) in probabilities.iter().enumerate() {
            let lo = probabilities[..i].iter().sum::<f64>();
            let u = (lo + *p * 0.5).clamp(0.0, 1.0);
            assert_eq!(
                select_offensive_play(&plays, &weights, previous, 200, false, u),
                plays[i].play_id,
                "fixed sample inside play {i} CDF interval"
            );
        }
        assert_eq!(
            select_offensive_play(&plays, &weights, previous, 200, false, 0.0),
            plays[0].play_id
        );
        assert!(total < 1.0, "previous-play discount lowers the total mass");
    }

    #[test]
    fn unlisted_play_gets_normal_and_fallback_weights_separately() {
        let plays = vec![make_playbook("spread_pnr"), make_playbook("five_out_delay")];
        let only_spread = vec![("spread_pnr".to_owned(), 1.0)];
        // Normal path: configured playbooks stay faithful to configured plays
        // (unlisted plays get 0.0); fallback is entered only if every configured
        // play is filtered/zero-weight, then unlisted plays receive 0.1.
        assert_eq!(
            select_offensive_play(
                &plays,
                &only_spread,
                PlayId::new("missing").unwrap(),
                200,
                false,
                0.99
            ),
            plays[0].play_id
        );
        let zero = vec![("spread_pnr".to_owned(), 0.0)];
        assert_eq!(
            select_offensive_play(
                &plays,
                &zero,
                PlayId::new("missing").unwrap(),
                20,
                false,
                0.99
            ),
            plays[1].play_id
        );
    }
}

#[cfg(test)]
mod screen_open_bonus_tests {
    use super::SimulationEngine;

    #[test]
    fn a_recent_pass_alone_earns_the_quick_look_even_after_dribbling() {
        let b = SimulationEngine::screen_open_bonus;
        // Open, frontcourt, no screen: the pass age alone opens the bonus (current behaviour).
        assert_eq!(
            b(true, false, false, false, 0, true, false),
            SimulationEngine::SCREEN_OPEN_BONUS
        );
        assert_eq!(b(true, false, false, false, 14, false, false), 0.30);
        // Past the quick-look window without a screen.
        assert_eq!(b(true, false, false, false, 15, true, false), 0.0);
    }

    #[test]
    fn screens_still_earn_the_bonus_regardless_of_dribble_or_pass_age() {
        let b = SimulationEngine::screen_open_bonus;
        assert_eq!(b(true, false, true, false, 99, false, false), 0.30);
        assert_eq!(b(true, false, false, true, 99, false, false), 0.30);
        assert_eq!(
            b(true, false, true, false, 99, false, true),
            SimulationEngine::SCREEN_OPEN_DROP_SHOOTER_BONUS
        );
        // The Drop-and-shooter uplift still needs a screen, not a mere catch.
        assert_eq!(b(true, false, false, false, 0, true, true), 0.30);
    }

    #[test]
    fn contested_or_backcourt_looks_never_earn_the_bonus() {
        let b = SimulationEngine::screen_open_bonus;
        assert_eq!(b(false, false, true, true, 0, true, true), 0.0);
        assert_eq!(b(true, true, true, true, 0, true, true), 0.0);
    }
}
