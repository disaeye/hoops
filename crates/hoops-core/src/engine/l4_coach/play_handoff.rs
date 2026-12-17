//! Resolve a scripted handoff from actual control, never from an off-ball anchor.
use crate::config_ir::CompiledPlayPhase;
use crate::engine::SimulationEngine;
use crate::enums::{GamePhase, PlayerActionState, ROSTER_IDX_NONE};
use crate::execution_hooks::{self, DecisionError};
use crate::model::{PlayHandoffAudit, PlayHandoffMode};

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(in crate::engine) struct HandoffPlan {
    pub mode: PlayHandoffMode,
    pub outlet: Option<u8>,
    pub target: (f64, f64),
}

impl SimulationEngine {
#[allow(dead_code)]
    pub(in crate::engine) fn record_play_handoff(
        &mut self,
        off: usize,
        from_phase: u8,
        to_phase: u8,
    ) {
        let Some(owner) = self
            .state
            .ball
            .owner_slot
            .filter(|&s| usize::from(s) / 5 == off)
        else {
            return;
        };
        let slot = usize::from(owner) % 5;
        let Some(phase) = self.active_play_phase(off) else {
            return;
        };
        let binding = self.state.slot_bindings[off];
        let role = binding.role_for_slot(slot);
        let live_screen = self.screen_has_live_handler(off, slot)
            && self.geom.dist_to_rim(
                self.state.players
                    [usize::from(self.state.team_states[off].active_lineup_slots[slot])]
                .x_m,
                self.state.players
                    [usize::from(self.state.team_states[off].active_lineup_slots[slot])]
                .y_m,
                crate::rules::attack_direction(self.state.quarter, off),
            ) > 3.6
            && phase.actions.iter().enumerate().any(|(actor, a)| {
                let target = usize::from(a.3).min(4);
                let primary = self
                    .playbooks
                    .iter()
                    .find(|p| p.play_id == self.state.active_play_id[off])
                    .is_some_and(|p| usize::from(p.role_priority[0]) == target);
                a.0 == 2
                    && binding.slot_for_role(actor).is_some_and(|scr_slot| {
                        scr_slot != slot
                            && self.state.team_states[off]
                                .active_lineup_slots
                                .get(scr_slot)
                                .is_some_and(|&r| r != ROSTER_IDX_NONE)
                    })
                    && (role == Some(target) || primary || phase.actions[target].0 == 1)
            });
        let proposed = self.plan_play_handoff(off, &phase, live_screen);
        let Ok(Some(plan)) = proposed else {
            if let Err(error) = proposed {
                self.accept_policy::<execution_hooks::PlayHandoff>(off, Err(error));
            }
            return;
        };
        self.pending_audit.play_handoff = Some(PlayHandoffAudit {
            from_phase,
            to_phase,
            handler_roster: self.state.team_states[off].active_lineup_slots[slot],
            handler_role: role.map(|i| i as u8),
            mode: plan.mode,
            outlet_slot: plan.outlet,
        });
    }

#[allow(dead_code)]
    pub(in crate::engine) fn plan_play_handoff(
        &self,
        off: usize,
        phase: &CompiledPlayPhase,
        has_ball_screen: bool,
    ) -> Result<Option<HandoffPlan>, DecisionError> {
        let Some(global) = self.state.ball.owner_slot else {
            return Ok(None);
        };
        let pos = usize::from(global) % 5;
        if usize::from(global) / 5 != off
            || !self.state.ball_in_frontcourt
            || self.state.game_phase != GamePhase::LiveBall
            || self.state.transition_window_ds[off] > 0
            || self.state.active_play_id[off].as_str() != "spread_pnr"
        {
            return Ok(None);
        }
        let line = self.state.team_states[off].active_lineup_slots;
        let roster = line[pos];
        if roster == ROSTER_IDX_NONE {
            return Ok(None);
        }
        let binding = self.state.slot_bindings[off];
        let role = binding.role_for_slot(pos).unwrap_or(pos);
        let player = &self.state.players[usize::from(roster)];
        let xy = (player.x_m, player.y_m);
        let own_action = phase.actions[role].0;
        let dir = crate::rules::attack_direction(self.state.quarter, off);
        let entry_phase = self
            .active_play_graph(off)
            .map_or(0, |graph| graph.initial_node);
        if self.state.play_phase_idx[off] == entry_phase
            || player.shot_windup_ticks > 0
            || self.player_has_pending_shot(roster)
            || (player.action_state == PlayerActionState::Drive && player.action_timer_ds > 0)
            || has_ball_screen
            || matches!(own_action, 1 | 5)
        {
            return Ok(Some(HandoffPlan {
                mode: PlayHandoffMode::Continue,
                outlet: None,
                target: xy,
            }));
        }
        // Retain only an already reachable short pass to a scripted handler.
        // Don't send the current holder to the creator's place or assume a pass occurred.
        let defense = self.state.team_states[1 - off].active_lineup_slots;
        let outlet = phase
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| matches!(a.0, 1 | 5))
            .filter_map(|(role, _)| {
                let slot = binding.slot_for_role(role)?;
                if slot == pos {
                    return None;
                }
                let &r = line.get(slot)?;
                let p = self.state.players.get(usize::from(r))?;
                let d = libm::hypot(p.x_m - xy.0, p.y_m - xy.1);
                if !(1.8..=5.5).contains(&d)
                    || p.x_m * dir < 1.35
                    || p.oob_reentry_pending
                    || p.z_m > 0.02
                    || self.geom.half_width_m - p.y_m.abs() < 0.65
                    || self.geom.half_length_m - p.x_m.abs() < 0.65
                {
                    return None;
                }
                let clear = defense
                    .iter()
                    .filter_map(|&r| self.state.players.get(usize::from(r)))
                    .all(|dr| {
                        libm::hypot(dr.x_m - p.x_m, dr.y_m - p.y_m) >= 1.1
                            && Self::point_to_segment_dist(dr.x_m, dr.y_m, xy.0, xy.1, p.x_m, p.y_m)
                                >= 0.65
                    });
                clear.then_some(((off * 5 + slot) as u8, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
            .map(|a| a.0);
        let team = self.team_policy_observation(off);
        let options = if outlet.is_some() {
            &[PlayHandoffMode::ShortReset, PlayHandoffMode::Release][..]
        } else {
            &[PlayHandoffMode::Release][..]
        };
        let mode = execution_hooks::decide_without_rng(
            self.policies.at::<execution_hooks::PlayHandoff>(team.side),
            &team,
            options,
            &outlet,
            |outlet| {
                Some(if outlet.is_some() {
                    PlayHandoffMode::ShortReset
                } else {
                    PlayHandoffMode::Release
                })
            },
            |mode| options.contains(mode),
        )?;
        match mode {
            None => return Ok(None),
            Some(PlayHandoffMode::ShortReset) => {
                return Ok(Some(HandoffPlan {
                    mode: PlayHandoffMode::ShortReset,
                    outlet,
                    target: xy,
                }))
            }
            Some(PlayHandoffMode::Release) => {}
            Some(PlayHandoffMode::Continue) => {
                unreachable!("continuation is not a candidate after the handoff gate")
            }
        }
        // Release the owner from the off-ball instruction. A dribbler by the
        // baseline can lift to the inside; a gathered holder stays on the pivot.
        let dribbling = player.footwork.dribble_status == crate::DribbleStatus::Dribbling;
        let target = if dribbling {
            let depth = (xy.0 * dir - if xy.1.abs() > 3.0 { 1.45 } else { 0.0 }).max(1.35);
            self.geom
                .inbounds_nav_bounds(0.85)
                .clamp(depth * dir, xy.1.clamp(-3.0, 3.0))
        } else {
            xy
        };
        Ok(Some(HandoffPlan {
            mode: PlayHandoffMode::Release,
            outlet: None,
            target,
        }))
    }
}
