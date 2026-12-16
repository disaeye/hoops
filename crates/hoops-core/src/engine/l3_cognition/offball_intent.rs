//! Phase 2 — 4-Player Off-Ball L3 Intent State Machine.
//!
//! Runs asynchronous per-player off-ball decision evaluation for the 4 non-ball-handling
//! offensive players using each player's fixed physiological `[t_min_ticks, t_max_ticks]`
//! `PlayerDecisionClock`, a shared pre-tick `CourtObservation` snapshot, batched
//! `DecisionRouter` dispatch, graceful `CodeDecisionProvider` fallback, and deterministic
//! L1 court target projection.

#![allow(dead_code)]

use std::collections::BTreeMap;

use hoops_spec::AttrIdx;

use crate::decision::{
    CodeDecisionProvider, CourtObservation, DecisionInput, DecisionKind, DecisionOutput,
    DecisionProvider, DecisionProviderError, DecisionRecord, DecisionRoleContext, DecisionSource,
    LegalAction, OffBallIntent, PlayerIntent,
};
use crate::enums::{BallState, GamePhase, PlayerActionState, ROSTER_IDX_NONE};
use crate::rng::Philox4x32_10;

use crate::engine::SimulationEngine;

const OFFBALL_RNG_DOMAIN: u32 = 0x4F42_494E; // "OBIN"
const RNG_TAG_WAKE_JITTER: u32 = 1;
const RNG_TAG_STEP_JITTER: u32 = 2;
const RNG_TAG_PROVIDER_SAMPLE: u32 = 3;
const RNG_TAG_FALLBACK_SAMPLE: u32 = 4;

#[derive(Debug, Clone)]
struct DueOffballActor {
    slot: usize,
    roster_idx: u8,
    cadence_ticks: u8,
    input: DecisionInput,
    is_custom_actor: bool,
    provider_id: String,
    provider_key: usize,
}

#[inline]
fn attr_norm(attrs: &[u8; 38], idx: AttrIdx) -> f64 {
    (f64::from(attrs[idx as usize]).clamp(25.0, 99.0) - 25.0) / 74.0
}

fn intent_action_id(intent: OffBallIntent) -> String {
    match intent {
        OffBallIntent::SpaceToCorner { left: true } => "space_corner_left".to_string(),
        OffBallIntent::SpaceToCorner { left: false } => "space_corner_right".to_string(),
        OffBallIntent::SpaceToWing { left: true } => "space_wing_left".to_string(),
        OffBallIntent::SpaceToWing { left: false } => "space_wing_right".to_string(),
        OffBallIntent::SpaceToDunker { left: true } => "space_dunker_left".to_string(),
        OffBallIntent::SpaceToDunker { left: false } => "space_dunker_right".to_string(),
        OffBallIntent::CutToRim => "cut_to_rim".to_string(),
        OffBallIntent::BackdoorCut => "backdoor_cut".to_string(),
        OffBallIntent::SetBallScreen => "set_ball_screen".to_string(),
        OffBallIntent::SetOffBallScreen { target_slot } => {
            format!("set_offball_screen_{target_slot}")
        }
        OffBallIntent::RollToRim => "roll_to_rim".to_string(),
        OffBallIntent::ShortRoll => "short_roll".to_string(),
        OffBallIntent::PopToPerimeter => "pop_to_perimeter".to_string(),
        OffBallIntent::CrashOffensiveGlass => "crash_offensive_glass".to_string(),
        OffBallIntent::TransitionGetBack => "transition_get_back".to_string(),
    }
}

fn parse_intent_action_id(id: &str) -> Option<OffBallIntent> {
    match id {
        "space_corner_left" => Some(OffBallIntent::SpaceToCorner { left: true }),
        "space_corner_right" => Some(OffBallIntent::SpaceToCorner { left: false }),
        "space_wing_left" => Some(OffBallIntent::SpaceToWing { left: true }),
        "space_wing_right" => Some(OffBallIntent::SpaceToWing { left: false }),
        "space_dunker_left" => Some(OffBallIntent::SpaceToDunker { left: true }),
        "space_dunker_right" => Some(OffBallIntent::SpaceToDunker { left: false }),
        "cut_to_rim" => Some(OffBallIntent::CutToRim),
        "backdoor_cut" => Some(OffBallIntent::BackdoorCut),
        "set_ball_screen" => Some(OffBallIntent::SetBallScreen),
        "roll_to_rim" => Some(OffBallIntent::RollToRim),
        "short_roll" => Some(OffBallIntent::ShortRoll),
        "pop_to_perimeter" => Some(OffBallIntent::PopToPerimeter),
        "crash_offensive_glass" => Some(OffBallIntent::CrashOffensiveGlass),
        "transition_get_back" => Some(OffBallIntent::TransitionGetBack),
        _ => id
            .strip_prefix("set_offball_screen_")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|&slot| slot < 5)
            .map(|target_slot| OffBallIntent::SetOffBallScreen { target_slot }),
    }
}

fn intent_label(intent: OffBallIntent) -> &'static str {
    match intent {
        OffBallIntent::SpaceToCorner { left: true } => "Space Left Corner",
        OffBallIntent::SpaceToCorner { left: false } => "Space Right Corner",
        OffBallIntent::SpaceToWing { left: true } => "Space Left Wing",
        OffBallIntent::SpaceToWing { left: false } => "Space Right Wing",
        OffBallIntent::SpaceToDunker { left: true } => "Space Left Dunker Spot",
        OffBallIntent::SpaceToDunker { left: false } => "Space Right Dunker Spot",
        OffBallIntent::CutToRim => "Cut To Rim",
        OffBallIntent::BackdoorCut => "Backdoor Cut",
        OffBallIntent::SetBallScreen => "Set Ball Screen",
        OffBallIntent::SetOffBallScreen { .. } => "Set Off-Ball Screen",
        OffBallIntent::RollToRim => "Roll To Rim",
        OffBallIntent::ShortRoll => "Short Roll",
        OffBallIntent::PopToPerimeter => "Pop To Perimeter",
        OffBallIntent::CrashOffensiveGlass => "Crash Offensive Glass",
        OffBallIntent::TransitionGetBack => "Transition Get Back",
    }
}

fn intent_description(intent: OffBallIntent) -> &'static str {
    match intent {
        OffBallIntent::SpaceToCorner { left: true } => {
            "Relocate to the left corner behind the three-point line to stretch the defense."
        }
        OffBallIntent::SpaceToCorner { left: false } => {
            "Relocate to the right corner behind the three-point line to stretch the defense."
        }
        OffBallIntent::SpaceToWing { left: true } => {
            "Space to the left wing above the break as a catch-and-shoot or swing outlet."
        }
        OffBallIntent::SpaceToWing { left: false } => {
            "Space to the right wing above the break as a catch-and-shoot or swing outlet."
        }
        OffBallIntent::SpaceToDunker { left: true } => {
            "Hold the left baseline dunker spot for a dump-off pass or offensive rebound angle."
        }
        OffBallIntent::SpaceToDunker { left: false } => {
            "Hold the right baseline dunker spot for a dump-off pass or offensive rebound angle."
        }
        OffBallIntent::CutToRim => "Make a hard diagonal cut into open space toward the basket.",
        OffBallIntent::BackdoorCut => {
            "Explode backdoor behind an overplaying defender toward the rim."
        }
        OffBallIntent::SetBallScreen => {
            "Sprint up to set a ball screen for the current ball handler."
        }
        OffBallIntent::SetOffBallScreen { .. } => {
            "Set an off-ball screen to free a teammate on the perimeter."
        }
        OffBallIntent::RollToRim => {
            "Dive hard to the rim immediately after setting the ball screen."
        }
        OffBallIntent::ShortRoll => {
            "Slip into the high-paint pocket to catch and make a 4-on-3 play."
        }
        OffBallIntent::PopToPerimeter => {
            "Pop behind the three-point arc after screening for a catch-and-shoot look."
        }
        OffBallIntent::CrashOffensiveGlass => {
            "Crash toward the rim to pursue an offensive rebound as the shot goes up."
        }
        OffBallIntent::TransitionGetBack => {
            "Sprint back to the defensive half-court to prevent a fast break."
        }
    }
}

fn intent_min_commit_ticks(intent: OffBallIntent, t_min_ticks: u8, cadence_ticks: u8) -> u8 {
    let desired = match intent {
        OffBallIntent::CutToRim
        | OffBallIntent::BackdoorCut
        | OffBallIntent::SetBallScreen
        | OffBallIntent::SetOffBallScreen { .. }
        | OffBallIntent::RollToRim
        | OffBallIntent::ShortRoll
        | OffBallIntent::PopToPerimeter => t_min_ticks.saturating_add(1),
        OffBallIntent::SpaceToCorner { .. }
        | OffBallIntent::SpaceToWing { .. }
        | OffBallIntent::SpaceToDunker { .. }
        | OffBallIntent::CrashOffensiveGlass
        | OffBallIntent::TransitionGetBack => t_min_ticks,
    };
    desired
        .min(cadence_ticks)
        .max(t_min_ticks.min(cadence_ticks))
}

impl SimulationEngine {
    #[inline]
    fn is_offball_clutch_active(&self) -> bool {
        self.state.quarter >= 4
            && self.state.game_clock_ds <= 1200
            && self.state.team_states[0]
                .score_on_court
                .abs_diff(self.state.team_states[1].score_on_court)
                <= 5
    }

    #[inline]
    fn offball_deterministic_sample(&self, roster_idx: u8, tag: u32, call_idx: u32) -> f64 {
        let counter = [
            self.state.possession_id,
            self.state.sim_tick,
            (u32::from(roster_idx) << 16) | (tag & 0xFFFF),
            call_idx ^ OFFBALL_RNG_DOMAIN,
        ];
        let words = Philox4x32_10::generate(self.philox_key, counter);
        Philox4x32_10::words_to_u53_low(words)
    }

    #[inline]
    fn is_shot_in_flight_or_rebound(&self) -> bool {
        matches!(
            self.state.game_phase,
            GamePhase::ShotInFlight | GamePhase::ReboundScramble
        ) || self.state.ball.ball_state == BallState::ShotFlight
            || self.state.ball.shot_ctx.is_some()
    }

    #[inline]
    fn clamp_court_xy(&self, x: f64, y: f64) -> [f64; 2] {
        let max_x = (self.geom.half_length_m - 0.55).max(0.5);
        let max_y = (self.geom.half_width_m - 0.55).max(0.5);
        [x.clamp(-max_x, max_x), y.clamp(-max_y, max_y)]
    }

    #[inline]
    fn corner_target_xy(&self, attack_dir: f64, left: bool) -> [f64; 2] {
        let rim = self.geom.rim_xy(attack_dir);
        let side_sign = if left { attack_dir } else { -attack_dir };
        let x = rim.0 - attack_dir * 0.45;
        let y = side_sign * (self.geom.corner_three_dist_m + 0.35);
        self.clamp_court_xy(x, y)
    }

    #[inline]
    fn current_handler_xy(&self, off_idx: usize) -> Option<(u8, f64, f64)> {
        let owner_slot = self.state.ball.owner_slot?;
        let owner_team = usize::from(owner_slot / 5);
        if owner_team != off_idx {
            return None;
        }
        let local_slot = usize::from(owner_slot % 5);
        let roster_idx = self.state.team_states[off_idx].active_lineup_slots[local_slot];
        if roster_idx == ROSTER_IDX_NONE {
            return None;
        }
        let p = &self.state.players[usize::from(roster_idx)];
        Some((roster_idx, p.x_m, p.y_m))
    }

    fn corner_occupied_by_other_teammate(
        &self,
        off_idx: usize,
        self_roster_idx: u8,
        attack_dir: f64,
        left: bool,
    ) -> bool {
        let target = self.corner_target_xy(attack_dir, left);
        for slot in 0..5usize {
            let r = self.state.team_states[off_idx].active_lineup_slots[slot];
            if r == ROSTER_IDX_NONE || r == self_roster_idx {
                continue;
            }
            let tp = &self.state.players[usize::from(r)];
            if tp.decision_clock.active_intent
                == PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left })
            {
                return true;
            }
            if libm::hypot(tp.x_m - target[0], tp.y_m - target[1]) <= 1.85 {
                return true;
            }
        }
        false
    }

    fn nearest_defender_dist(&self, off_idx: usize, x_m: f64, y_m: f64) -> f64 {
        let def_idx = 1 - off_idx;
        let mut best = f64::INFINITY;
        for slot in 0..5usize {
            let r = self.state.team_states[def_idx].active_lineup_slots[slot];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let dp = &self.state.players[usize::from(r)];
            let d = libm::hypot(dp.x_m - x_m, dp.y_m - y_m);
            if d < best {
                best = d;
            }
        }
        if best.is_finite() {
            best
        } else {
            10.0
        }
    }

    /// Wake all 4 off-ball offensive actors in response to a court event (pass, drive,
    /// shot release, screen contact, etc.), computing each player's cadence strictly
    /// within their fixed physiological `[t_min_ticks, t_max_ticks]` bounds.
    pub(in crate::engine) fn wake_offball_actors_on_event(
        &mut self,
        off_idx: usize,
        interrupt_commit: bool,
    ) {
        if off_idx >= 2 {
            return;
        }
        let sim_tick = self.state.sim_tick;
        let clutch_active = self.is_offball_clutch_active();
        let owner_slot = self.state.ball.owner_slot;

        for slot in 0..5usize {
            let roster_idx = self.state.team_states[off_idx].active_lineup_slots[slot];
            if roster_idx == ROSTER_IDX_NONE {
                continue;
            }
            let global_slot = (off_idx * 5 + slot) as u8;
            if owner_slot == Some(global_slot) {
                continue;
            }
            let r_usize = usize::from(roster_idx);
            let rank = r_usize % 15;
            let Some(snap) = self.teams[off_idx].players.get(rank) else {
                continue;
            };
            let jitter = self.offball_deterministic_sample(roster_idx, RNG_TAG_WAKE_JITTER, 0);
            let player = &mut self.state.players[r_usize];
            let cadence = player.decision_clock.compute_cadence(
                &snap.attributes.0,
                DecisionRoleContext::OffBall,
                player.cumulative_stamina,
                player.burst_energy,
                player.contact_recovery_ticks,
                clutch_active,
                jitter,
            );
            player
                .decision_clock
                .schedule_event_wake(sim_tick, cadence, interrupt_commit);
        }
    }

    fn score_offball_candidates(
        &self,
        off_idx: usize,
        roster_idx: u8,
        attack_dir: f64,
        shot_in_flight: bool,
    ) -> ([(OffBallIntent, f64); 16], usize) {
        let mut buf = [(OffBallIntent::SpaceToWing { left: true }, 0.0_f64); 16];
        let mut len = 0usize;

        let r_usize = usize::from(roster_idx);
        let rank = r_usize % 15;
        let Some(snap) = self.teams[off_idx].players.get(rank) else {
            return (buf, 0);
        };
        let attrs = &snap.attributes.0;
        let player = &self.state.players[r_usize];
        let lineup = &self.state.team_states[off_idx].active_lineup_slots;
        let on_court_snaps: [Option<&crate::config_ir::CompiledPlayerSnapshot>; 5] =
            core::array::from_fn(|slot| {
                let r = lineup[slot];
                if r == ROSTER_IDX_NONE {
                    None
                } else {
                    self.teams[off_idx].players.get(usize::from(r) % 15)
                }
            });
        let team_identity = crate::tactics::evaluate_offensive_identity(
            &self.teams[off_idx].tactics,
            self.state.active_pace[off_idx],
            &on_court_snaps,
        );
        let ob_id = team_identity.offball;
        let rim = self.geom.rim_xy(attack_dir);
        let dist_to_rim = libm::hypot(player.x_m - rim.0, player.y_m - rim.1);

        let three_pt = attr_norm(attrs, AttrIdx::ThreePoint);
        let catch_shoot = attr_norm(attrs, AttrIdx::CatchAndShoot);
        let mid_range = attr_norm(attrs, AttrIdx::MidRange);
        let layup = attr_norm(attrs, AttrIdx::Layup);
        let dunk = attr_norm(attrs, AttrIdx::Dunk);
        let close_touch = attr_norm(attrs, AttrIdx::CloseTouch);
        let hands = attr_norm(attrs, AttrIdx::HandsCatch);
        let pass_vision = attr_norm(attrs, AttrIdx::PassVision);
        let offball_mv = attr_norm(attrs, AttrIdx::OffBallMovement);
        let screen_set = attr_norm(attrs, AttrIdx::ScreenSetting);
        let strength = attr_norm(attrs, AttrIdx::Strength);
        let oreb = attr_norm(attrs, AttrIdx::OffensiveRebound);
        let top_speed = attr_norm(attrs, AttrIdx::TopSpeed);
        let accel = attr_norm(attrs, AttrIdx::Acceleration);
        let hustle = attr_norm(attrs, AttrIdx::Hustle);
        let perim_def = attr_norm(attrs, AttrIdx::PerimeterDefense);

        let mut push_action = |intent: OffBallIntent, score: f64| {
            if len < buf.len() {
                let rounded = (score * 1000.0).round() / 1000.0;
                buf[len] = (intent, rounded);
                len += 1;
            }
        };

        if shot_in_flight {
            let prox_bonus = ((7.5 - dist_to_rim) / 7.5).clamp(0.0, 1.0) * 0.35;
            let crash_score = 0.30
                + 0.35 * oreb
                + 0.15 * hustle
                + 0.10 * strength
                + prox_bonus
                + ob_id.crash_orb_delta;
            let back_score = 0.32
                + 0.28 * top_speed
                + 0.18 * perim_def
                + 0.12 * hustle
                + ((dist_to_rim - 4.0) / 6.0).clamp(0.0, 1.0) * 0.35
                - ob_id.crash_orb_delta;
            push_action(OffBallIntent::CrashOffensiveGlass, crash_score);
            push_action(OffBallIntent::TransitionGetBack, back_score);
            return (buf, len);
        }

        let handler = self.current_handler_xy(off_idx);
        let dist_to_handler = handler
            .map(|(_, hx, hy)| libm::hypot(player.x_m - hx, player.y_m - hy))
            .unwrap_or(10.0);
        let nearest_def = self.nearest_defender_dist(off_idx, player.x_m, player.y_m);

        let active_screen_for_actor = player.decision_clock.active_intent
            == PlayerIntent::OffBall(OffBallIntent::SetBallScreen)
            || player.action_state == PlayerActionState::SetScreen
            || ((self.state.play_screen_contact_ds[off_idx] > 0
                || self.state.screen_ready_ticks[off_idx] > 0)
                && dist_to_handler <= 3.2);

        if active_screen_for_actor {
            let roll_score = 0.55
                + 0.25 * dunk
                + 0.18 * layup
                + 0.12 * hands
                + 0.10 * top_speed
                + 0.5 * ob_id.dunker_space_delta;
            let short_roll_score =
                0.48 + 0.25 * pass_vision + 0.18 * mid_range + 0.14 * close_touch + 0.10 * hands;
            let pop_score = 0.50
                + 0.35 * three_pt
                + 0.25 * catch_shoot
                + 0.08 * offball_mv
                + 0.5 * ob_id.perimeter_space_delta;
            push_action(OffBallIntent::RollToRim, roll_score);
            push_action(OffBallIntent::ShortRoll, short_roll_score);
            push_action(OffBallIntent::PopToPerimeter, pop_score);
        }

        // Spacing candidates (corner deconfliction prevents 2 teammates targeting same corner).
        let handler_driving_xy = handler.and_then(|(hr, hx, hy)| {
            (self.state.players[usize::from(hr)].action_state == PlayerActionState::Drive)
                .then_some((hx, hy))
        });
        let shooter_fit = 0.55 * three_pt + 0.45 * catch_shoot;
        for left in [true, false] {
            if !self.corner_occupied_by_other_teammate(off_idx, roster_idx, attack_dir, left) {
                let target = self.corner_target_xy(attack_dir, left);
                let d_corner = libm::hypot(player.x_m - target[0], player.y_m - target[1]);
                let prox = (1.0 - (d_corner / 12.0).clamp(0.0, 1.0)) * 0.18;
                let drive_bias = handler_driving_xy.map_or(0.0, |(hx, hy)| {
                    if libm::hypot(target[0] - hx, target[1] - hy) >= 3.0 {
                        0.08
                    } else {
                        -0.06
                    }
                });
                let score = 0.42
                    + 0.34 * shooter_fit
                    + 0.10 * offball_mv
                    + prox
                    + drive_bias
                    + ob_id.perimeter_space_delta;
                push_action(OffBallIntent::SpaceToCorner { left }, score);
            }
        }

        for left in [true, false] {
            let side_sign = if left { attack_dir } else { -attack_dir };
            let r = self.geom.three_arc_radius_m + 0.45;
            let wing_xy =
                self.clamp_court_xy(rim.0 - attack_dir * (r * 0.70), side_sign * (r * 0.74));
            let d_wing = libm::hypot(player.x_m - wing_xy[0], player.y_m - wing_xy[1]);
            let prox = (1.0 - (d_wing / 12.0).clamp(0.0, 1.0)) * 0.16;
            let drive_bias = handler_driving_xy.map_or(0.0, |(hx, hy)| {
                if libm::hypot(wing_xy[0] - hx, wing_xy[1] - hy) >= 3.2 {
                    0.06
                } else {
                    -0.05
                }
            });
            let score = 0.40
                + 0.30 * shooter_fit
                + 0.10 * offball_mv
                + prox
                + drive_bias
                + ob_id.perimeter_space_delta;
            push_action(OffBallIntent::SpaceToWing { left }, score);
        }

        let dunker_left = (player.y_m * attack_dir) >= 0.0;
        let dunker_score = 0.36
            + 0.25 * dunk
            + 0.20 * layup
            + 0.15 * close_touch
            + 0.12 * oreb
            - 0.22 * three_pt
            + ob_id.dunker_space_delta;
        push_action(
            OffBallIntent::SpaceToDunker { left: dunker_left },
            dunker_score,
        );

        // Cutting candidates.
        let mut active_cutters = 0usize;
        let mut paint_crowded = false;
        let mut other_screener = false;
        for slot in 0..5usize {
            let r = self.state.team_states[off_idx].active_lineup_slots[slot];
            if r == ROSTER_IDX_NONE || r == roster_idx {
                continue;
            }
            let tp = &self.state.players[usize::from(r)];
            if matches!(
                tp.decision_clock.active_intent,
                PlayerIntent::OffBall(OffBallIntent::CutToRim | OffBallIntent::BackdoorCut)
            ) || (tp.offball_cut_timer_ds > 0 && matches!(tp.offball_cut_kind, 1 | 2))
            {
                active_cutters += 1;
            }
            if libm::hypot(tp.x_m - rim.0, tp.y_m - rim.1) < 2.4 {
                paint_crowded = true;
            }
            if tp.decision_clock.active_intent
                == PlayerIntent::OffBall(OffBallIntent::SetBallScreen)
            {
                other_screener = true;
            }
        }

        if dist_to_rim > 2.4 && active_cutters < 2 {
            let open_paint = if paint_crowded { -0.15 } else { 0.14 };
            let cut_score = 0.40
                + 0.28 * offball_mv
                + 0.18 * layup
                + 0.14 * accel
                + 0.10 * dunk
                + open_paint
                + ob_id.cut_activity_delta;
            push_action(OffBallIntent::CutToRim, cut_score);
        }

        if dist_to_rim > 4.2 && nearest_def <= 2.6 && active_cutters < 2 {
            let overplay_bonus = ((2.6 - nearest_def) / 2.6).clamp(0.0, 1.0) * 0.24;
            let backdoor_score = 0.38
                + 0.28 * offball_mv
                + 0.18 * accel
                + 0.12 * hands
                + 0.10 * layup
                + overplay_bonus
                + ob_id.cut_activity_delta;
            push_action(OffBallIntent::BackdoorCut, backdoor_score);
        }

        // Ball screen candidate.
        if handler.is_some()
            && !active_screen_for_actor
            && !other_screener
            && dist_to_handler <= 8.5
        {
            let prox = (1.0 - (dist_to_handler / 8.5).clamp(0.0, 1.0)) * 0.18;
            let screen_score =
                0.34 + 0.34 * screen_set + 0.22 * strength + 0.10 * hustle + prox - 0.12 * three_pt;
            push_action(OffBallIntent::SetBallScreen, screen_score);
        }

        (buf, len)
    }

    fn build_offball_legal_actions(
        &self,
        off_idx: usize,
        roster_idx: u8,
        attack_dir: f64,
        shot_in_flight: bool,
    ) -> Vec<LegalAction> {
        let (buf, len) =
            self.score_offball_candidates(off_idx, roster_idx, attack_dir, shot_in_flight);
        let mut actions = Vec::with_capacity(len);
        for &(intent, rounded) in &buf[..len] {
            actions.push(LegalAction {
                id: intent_action_id(intent),
                label: intent_label(intent).to_string(),
                description: intent_description(intent).to_string(),
                code_score: Some(rounded),
            });
        }
        actions
    }

    fn apply_offball_legacy_bridge(&mut self, roster_idx: u8, intent: OffBallIntent) {
        let player = &mut self.state.players[usize::from(roster_idx)];
        let side = if player.y_m >= 0.0 { 1 } else { -1 };
        match intent {
            OffBallIntent::CutToRim => {
                player.offball_cut_kind = 1;
                player.offball_cut_timer_ds = 16;
                player.offball_cut_side = side;
            }
            OffBallIntent::BackdoorCut => {
                player.offball_cut_kind = 2;
                player.offball_cut_timer_ds = 14;
                player.offball_cut_side = side;
            }
            OffBallIntent::RollToRim => {
                player.offball_cut_kind = 1;
                player.offball_cut_timer_ds = 14;
                player.offball_cut_side = side;
            }
            OffBallIntent::PopToPerimeter => {
                player.offball_cut_kind = 3;
                player.offball_cut_timer_ds = 10;
                player.offball_cut_side = side;
            }
            OffBallIntent::SpaceToCorner { .. }
            | OffBallIntent::SpaceToWing { .. }
            | OffBallIntent::SpaceToDunker { .. }
            | OffBallIntent::SetBallScreen
            | OffBallIntent::SetOffBallScreen { .. }
            | OffBallIntent::ShortRoll
            | OffBallIntent::CrashOffensiveGlass
            | OffBallIntent::TransitionGetBack => {
                player.offball_cut_kind = 0;
                player.offball_cut_timer_ds = 0;
            }
        }
    }

    /// Evaluate all due off-ball attackers (in canonical slot order `0..5`, skipping the
    /// ball handler) sharing a single pre-tick `CourtObservation` snapshot, dispatching via
    /// `DecisionRouter::provider_for_actor` / `decide_batch`, falling back to
    /// `CodeDecisionProvider` on illegal or errored outputs, and committing the chosen
    /// `PlayerIntent::OffBall` onto each actor's `decision_clock`.
    pub(in crate::engine) fn step_offball_decisions(&mut self, off_idx: usize) {
        if off_idx >= 2 {
            return;
        }
        let sim_tick = self.state.sim_tick;
        let side = Self::policy_side(off_idx);
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let shot_in_flight = self.is_shot_in_flight_or_rebound();
        let clutch_active = self.is_offball_clutch_active();
        let owner_slot = self.state.ball.owner_slot;

        // Collect due off-ball slots in canonical order 0..5 on the stack (zero allocations).
        let mut due_slots = [(0usize, 0u8); 5];
        let mut due_count = 0usize;
        for slot in 0..5usize {
            let roster_idx = self.state.team_states[off_idx].active_lineup_slots[slot];
            if roster_idx == ROSTER_IDX_NONE {
                continue;
            }
            let global_slot = (off_idx * 5 + slot) as u8;
            if owner_slot == Some(global_slot) {
                continue;
            }
            if self.state.players[usize::from(roster_idx)]
                .decision_clock
                .is_due(sim_tick)
            {
                due_slots[due_count] = (slot, roster_idx);
                due_count += 1;
            }
        }
        if due_count == 0 {
            return;
        }

        let allow_legacy_bridge =
            self.state.ball_in_frontcourt && self.state.transition_lanes.is_none();

        let any_needs_provider = (0..due_count).any(|i| {
            let (_, roster_idx) = due_slots[i];
            self.decision_router.should_invoke_for_actor(
                side,
                Some(roster_idx),
                DecisionKind::OffBallDecision,
            ) || self
                .decision_router
                .provider_for_actor(side, Some(roster_idx), DecisionKind::OffBallDecision)
                .id()
                != "code_default"
        });

        if !any_needs_provider {
            // Zero-allocation native fast path matching `CodeDecisionProvider::default()` (argmax).
            let mut claimed_corner = [false; 2];
            for slot in 0..5usize {
                let r = self.state.team_states[off_idx].active_lineup_slots[slot];
                if r == ROSTER_IDX_NONE || (0..due_count).any(|i| due_slots[i].1 == r) {
                    continue;
                }
                if let PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left }) =
                    self.state.players[usize::from(r)]
                        .decision_clock
                        .active_intent
                {
                    claimed_corner[usize::from(left)] = true;
                }
            }

            for &(_slot, roster_idx) in &due_slots[..due_count] {
                let r_usize = usize::from(roster_idx);
                let rank = r_usize % 15;
                let Some(snap) = self.teams[off_idx].players.get(rank) else {
                    continue;
                };
                let (scored, count) =
                    self.score_offball_candidates(off_idx, roster_idx, attack_dir, shot_in_flight);
                if count == 0 {
                    continue;
                }
                let jitter = self.offball_deterministic_sample(roster_idx, RNG_TAG_STEP_JITTER, 0);
                let player = &self.state.players[r_usize];
                let cadence_ticks = player.decision_clock.compute_cadence(
                    &snap.attributes.0,
                    DecisionRoleContext::OffBall,
                    player.cumulative_stamina,
                    player.burst_energy,
                    player.contact_recovery_ticks,
                    clutch_active,
                    jitter,
                );
                let mut chosen_intent = scored[..count]
                    .iter()
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|&(intent, _)| intent)
                    .unwrap_or(scored[0].0);

                if let OffBallIntent::SpaceToCorner { left } = chosen_intent {
                    if claimed_corner[usize::from(left)] {
                        chosen_intent = if !claimed_corner[usize::from(!left)] {
                            OffBallIntent::SpaceToCorner { left: !left }
                        } else {
                            OffBallIntent::SpaceToWing { left }
                        };
                    }
                }
                if let OffBallIntent::SpaceToCorner { left } = chosen_intent {
                    claimed_corner[usize::from(left)] = true;
                }

                let t_min = self.state.players[r_usize]
                    .decision_clock
                    .bounds
                    .t_min_ticks;
                let min_commit_ticks = intent_min_commit_ticks(chosen_intent, t_min, cadence_ticks);

                self.state.players[r_usize].decision_clock.commit_intent(
                    sim_tick,
                    PlayerIntent::OffBall(chosen_intent),
                    cadence_ticks,
                    min_commit_ticks,
                );
                if allow_legacy_bridge {
                    self.apply_offball_legacy_bridge(roster_idx, chosen_intent);
                }
            }
            return;
        }

        // Capture one shared pre-tick CourtObservation snapshot for all due off-ball actors.
        let mut base_ctx = BTreeMap::new();
        base_ctx.insert("shot_in_flight".to_string(), shot_in_flight.to_string());
        base_ctx.insert(
            "game_phase".to_string(),
            format!("{:?}", self.state.game_phase),
        );
        let base_obs: CourtObservation = self.build_court_observation(off_idx, None, base_ctx);

        let mut due_actors: Vec<DueOffballActor> = Vec::with_capacity(due_count);
        for &(slot, roster_idx) in &due_slots[..due_count] {
            let r_usize = usize::from(roster_idx);
            let rank = r_usize % 15;
            let Some(snap) = self.teams[off_idx].players.get(rank) else {
                continue;
            };
            let legal_actions =
                self.build_offball_legal_actions(off_idx, roster_idx, attack_dir, shot_in_flight);
            if legal_actions.is_empty() {
                continue;
            }

            let jitter = self.offball_deterministic_sample(roster_idx, RNG_TAG_STEP_JITTER, 0);
            let player = &self.state.players[r_usize];
            let cadence_ticks = player.decision_clock.compute_cadence(
                &snap.attributes.0,
                DecisionRoleContext::OffBall,
                player.cumulative_stamina,
                player.burst_energy,
                player.contact_recovery_ticks,
                clutch_active,
                jitter,
            );

            let mut obs = base_obs.clone();
            obs.actor_roster_idx = Some(roster_idx);
            obs.context.insert("slot".to_string(), slot.to_string());
            if let PlayerIntent::OffBall(prev) = player.decision_clock.active_intent {
                obs.context
                    .insert("active_intent".to_string(), intent_action_id(prev));
            }

            let input = DecisionInput {
                kind: DecisionKind::OffBallDecision,
                instruction: "Choose the optimal off-ball offensive intent.".to_string(),
                observation: obs,
                legal_actions,
            };

            let provider = self.decision_router.provider_for_actor(
                side,
                Some(roster_idx),
                DecisionKind::OffBallDecision,
            );
            let provider_id = provider.id().to_string();
            let provider_key =
                std::ptr::from_ref::<dyn DecisionProvider>(provider) as *const () as usize;
            let is_custom_actor = self.decision_router.should_invoke_for_actor(
                side,
                Some(roster_idx),
                DecisionKind::OffBallDecision,
            ) || provider_id != "code_default";

            due_actors.push(DueOffballActor {
                slot,
                roster_idx,
                cadence_ticks,
                input,
                is_custom_actor,
                provider_id,
                provider_key,
            });
        }
        if due_actors.is_empty() {
            return;
        }

        // Group due actors by provider pointer identity while preserving canonical slot order.
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
        for (idx, actor) in due_actors.iter().enumerate() {
            if let Some((_, indices)) = groups.iter_mut().find(|(k, _)| *k == actor.provider_key) {
                indices.push(idx);
            } else {
                groups.push((actor.provider_key, vec![idx]));
            }
        }

        // Dispatch via decide_batch per provider group.
        let mut raw_results: Vec<Option<Result<DecisionOutput, DecisionProviderError>>> =
            (0..due_actors.len()).map(|_| None).collect();
        for (_, indices) in groups {
            let first_actor = &due_actors[indices[0]];
            let provider = self.decision_router.provider_for_actor(
                side,
                Some(first_actor.roster_idx),
                DecisionKind::OffBallDecision,
            );
            let batch_inputs: Vec<DecisionInput> = indices
                .iter()
                .map(|&i| due_actors[i].input.clone())
                .collect();
            let first_roster = first_actor.roster_idx;
            let mut sample_seq = 0u32;
            let mut rng_sample = || {
                let s = self.offball_deterministic_sample(
                    first_roster,
                    RNG_TAG_PROVIDER_SAMPLE,
                    sample_seq,
                );
                sample_seq = sample_seq.saturating_add(1);
                s
            };
            let batch_outputs = provider.decide_batch(&batch_inputs, &mut rng_sample);
            let mut out_iter = batch_outputs.into_iter();
            for actor_idx in indices {
                raw_results[actor_idx] = Some(out_iter.next().unwrap_or_else(|| {
                    Err(DecisionProviderError::Protocol(
                        "provider decide_batch returned fewer outputs than inputs".to_string(),
                    ))
                }));
            }
        }

        // Track corners already claimed by non-due teammates or earlier due teammates in this tick.
        let mut claimed_corner = [false; 2]; // [right (left=false), left (left=true)]
        for slot in 0..5usize {
            let r = self.state.team_states[off_idx].active_lineup_slots[slot];
            if r == ROSTER_IDX_NONE || due_actors.iter().any(|a| a.roster_idx == r) {
                continue;
            }
            if let PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left }) = self.state.players
                [usize::from(r)]
            .decision_clock
            .active_intent
            {
                claimed_corner[usize::from(left)] = true;
            }
        }

        let fallback_provider = CodeDecisionProvider::default();

        // Validate, resolve fallback, record tape, and commit in canonical slot order.
        for (actor_idx, actor) in due_actors.into_iter().enumerate() {
            let _slot = actor.slot;
            let mut fb_seq = 0u32;
            let mut fallback_rng = || {
                let s = self.offball_deterministic_sample(
                    actor.roster_idx,
                    RNG_TAG_FALLBACK_SAMPLE,
                    fb_seq,
                );
                fb_seq = fb_seq.saturating_add(1);
                s
            };

            let (
                mut chosen_intent,
                chosen_label,
                chosen_conf,
                chosen_probs,
                chosen_rationale,
                chosen_source,
            ) = match raw_results[actor_idx].take().unwrap() {
                Ok(out) => {
                    let matched_action = actor
                        .input
                        .legal_actions
                        .iter()
                        .find(|a| a.id == out.action_id);
                    let parsed =
                        matched_action.and_then(|a| parse_intent_action_id(&a.id).map(|i| (a, i)));
                    if let Some((action, intent)) = parsed {
                        (
                            intent,
                            action.label.clone(),
                            out.confidence,
                            out.probabilities,
                            out.rationale,
                            out.source,
                        )
                    } else {
                        let fb = fallback_provider
                            .decide(&actor.input, &mut fallback_rng)
                            .ok();
                        let fb_action = fb
                            .as_ref()
                            .and_then(|o| {
                                actor
                                    .input
                                    .legal_actions
                                    .iter()
                                    .find(|a| a.id == o.action_id)
                            })
                            .unwrap_or(&actor.input.legal_actions[0]);
                        let fb_intent = parse_intent_action_id(&fb_action.id)
                            .unwrap_or(OffBallIntent::SpaceToWing { left: true });
                        (
                            fb_intent,
                            fb_action.label.clone(),
                            None,
                            None,
                            Some(format!("illegal action '{}' rejected", out.action_id)),
                            DecisionSource::ModelFallback {
                                profile_id: actor.provider_id.clone(),
                                reason: format!("illegal action_id '{}'", out.action_id),
                            },
                        )
                    }
                }
                Err(err) => {
                    let fb = fallback_provider
                        .decide(&actor.input, &mut fallback_rng)
                        .ok();
                    let fb_action = fb
                        .as_ref()
                        .and_then(|o| {
                            actor
                                .input
                                .legal_actions
                                .iter()
                                .find(|a| a.id == o.action_id)
                        })
                        .unwrap_or(&actor.input.legal_actions[0]);
                    let fb_intent = parse_intent_action_id(&fb_action.id)
                        .unwrap_or(OffBallIntent::SpaceToWing { left: true });
                    (
                        fb_intent,
                        fb_action.label.clone(),
                        None,
                        None,
                        Some(format!("provider error: {err}")),
                        DecisionSource::ModelFallback {
                            profile_id: actor.provider_id.clone(),
                            reason: err.to_string(),
                        },
                    )
                }
            };

            // Prevent two teammates evaluating on the same tick from targeting the exact same corner.
            if let OffBallIntent::SpaceToCorner { left } = chosen_intent {
                if claimed_corner[usize::from(left)] {
                    chosen_intent = if !claimed_corner[usize::from(!left)] {
                        OffBallIntent::SpaceToCorner { left: !left }
                    } else {
                        OffBallIntent::SpaceToWing { left }
                    };
                }
            }
            if let OffBallIntent::SpaceToCorner { left } = chosen_intent {
                claimed_corner[usize::from(left)] = true;
            }

            let t_min = self.state.players[usize::from(actor.roster_idx)]
                .decision_clock
                .bounds
                .t_min_ticks;
            let min_commit_ticks =
                intent_min_commit_ticks(chosen_intent, t_min, actor.cadence_ticks);

            self.state.players[usize::from(actor.roster_idx)]
                .decision_clock
                .commit_intent(
                    sim_tick,
                    PlayerIntent::OffBall(chosen_intent),
                    actor.cadence_ticks,
                    min_commit_ticks,
                );
            if allow_legacy_bridge {
                self.apply_offball_legacy_bridge(actor.roster_idx, chosen_intent);
            }

            if actor.is_custom_actor
                && self.decision_router.record_tape()
                && self.decision_tape.len() < self.decision_router.max_tape_records()
            {
                let _ = chosen_label;
                let final_id = intent_action_id(chosen_intent);
                let final_label = intent_label(chosen_intent).to_string();
                self.decision_tape.push(DecisionRecord {
                    tick: sim_tick,
                    quarter: self.state.quarter,
                    game_clock_ds: self.state.game_clock_ds,
                    side,
                    kind: DecisionKind::OffBallDecision,
                    actor_roster_idx: Some(actor.roster_idx),
                    action_id: final_id,
                    action_label: final_label,
                    confidence: chosen_conf,
                    probabilities: chosen_probs,
                    rationale: chosen_rationale,
                    cadence_ticks: Some(actor.cadence_ticks),
                    source: chosen_source,
                });
            }
        }
    }

    /// Pure deterministic helper translating a player's active `OffBallIntent` into an L1
    /// court target coordinate `[x_m, y_m]`, respecting attack direction and court bounds.
    pub(in crate::engine) fn offball_intent_target_xy(
        &self,
        off_idx: usize,
        roster_idx: u8,
    ) -> Option<[f64; 2]> {
        if off_idx >= 2 || usize::from(roster_idx) >= self.state.players.len() {
            return None;
        }
        // Yield to backcourt advance and active fast-break transition lanes so half-court
        // L3 off-ball intents never pull the local outlet or break runners out of position.
        if !self.state.ball_in_frontcourt || self.state.transition_lanes.is_some() {
            return None;
        }
        let player = &self.state.players[usize::from(roster_idx)];
        let PlayerIntent::OffBall(intent) = player.decision_clock.active_intent else {
            return None;
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim = self.geom.rim_xy(attack_dir);

        let (x, y) = match intent {
            OffBallIntent::SpaceToCorner { left } => {
                let xy = self.corner_target_xy(attack_dir, left);
                (xy[0], xy[1])
            }
            OffBallIntent::SpaceToWing { left } => {
                let side_sign = if left { attack_dir } else { -attack_dir };
                let r = self.geom.three_arc_radius_m + 0.45;
                (rim.0 - attack_dir * (r * 0.70), side_sign * (r * 0.74))
            }
            OffBallIntent::SpaceToDunker { left } => {
                let side_sign = if left { attack_dir } else { -attack_dir };
                (
                    rim.0 - attack_dir * 1.10,
                    side_sign * (self.geom.paint_width_m * 0.5 + 0.55),
                )
            }
            OffBallIntent::CutToRim => (
                rim.0 - attack_dir * 1.35,
                (player.y_m * 0.25).clamp(-1.10, 1.10),
            ),
            OffBallIntent::BackdoorCut => (
                rim.0 - attack_dir * 0.95,
                if player.y_m >= 0.0 { 0.85 } else { -0.85 },
            ),
            OffBallIntent::SetBallScreen => {
                if let Some((_, hx, hy)) = self.current_handler_xy(off_idx) {
                    let lat = if hy >= 0.0 { -0.85 } else { 0.85 };
                    (hx + attack_dir * 0.95, hy + lat)
                } else {
                    (rim.0 - attack_dir * 7.80, 0.0)
                }
            }
            OffBallIntent::SetOffBallScreen { target_slot } => {
                let slot = usize::from(target_slot.min(4));
                let target_r = self.state.team_states[off_idx].active_lineup_slots[slot];
                if target_r != ROSTER_IDX_NONE && target_r != roster_idx {
                    let tp = &self.state.players[usize::from(target_r)];
                    (tp.x_m - attack_dir * 0.85, tp.y_m * 0.85)
                } else {
                    (rim.0 - attack_dir * self.geom.paint_length_m, 0.0)
                }
            }
            OffBallIntent::RollToRim => (
                rim.0 - attack_dir * 1.65,
                (player.y_m * 0.20).clamp(-0.90, 0.90),
            ),
            OffBallIntent::ShortRoll => (
                rim.0 - attack_dir * (self.geom.paint_length_m - 0.80),
                (player.y_m * 0.35).clamp(-1.50, 1.50),
            ),
            OffBallIntent::PopToPerimeter => {
                let r = self.geom.three_arc_radius_m + 0.55;
                let y = if player.y_m.abs() < 0.80 {
                    0.0
                } else {
                    player.y_m.signum() * (r * 0.38)
                };
                (rim.0 - attack_dir * (r * 0.92), y)
            }
            OffBallIntent::CrashOffensiveGlass => (
                rim.0 - attack_dir * 1.45,
                (player.y_m * 0.45).clamp(-1.80, 1.80),
            ),
            OffBallIntent::TransitionGetBack => (
                -attack_dir * (self.geom.half_length_m * 0.32),
                (player.y_m * 0.40).clamp(-2.50, 2.50),
            ),
        };

        Some(self.clamp_court_xy(x, y))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::decision::TeamSide;
    use crate::decision::{CognitiveBounds, DecisionRouter};
    use crate::model::VecSimSink;
    use crate::test_common as common;

    fn setup_live_offense_engine(seed: u64) -> SimulationEngine {
        let spec = common::make_init_spec(seed);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.sim_tick = 10;
        engine.state.quarter = 1;
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_id = 3;
        engine.state.possession_side = Some(crate::enums::CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(crate::enums::CommandSide::Home);
        crate::rules::set_clocks_exact_ds(&mut engine.state, 600, Some(180));

        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        // Position 5 home attackers in half-court offense (slot 0 is ball handler).
        let off_coords = [
            (attack_dir * 5.0, 0.0),  // slot 0: ball handler
            (attack_dir * 8.0, 5.2),  // slot 1: left wing
            (attack_dir * 8.0, -5.2), // slot 2: right wing
            (attack_dir * 11.2, 4.0), // slot 3: forward
            (attack_dir * 7.2, 1.4),  // slot 4: screener / big
        ];
        for (slot, &(x, y)) in off_coords.iter().enumerate() {
            let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
            let p = &mut engine.state.players[r];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = if slot == 0 {
                PlayerActionState::Dribble
            } else {
                PlayerActionState::Idle
            };
        }

        // Position 5 away defenders.
        let def_coords = [
            (attack_dir * 6.5, 0.0),
            (attack_dir * 9.0, 4.5), // tight on slot 1 (allows backdoor)
            (attack_dir * 9.5, -4.8),
            (attack_dir * 11.8, 3.2),
            (attack_dir * 9.8, 0.8),
        ];
        for (slot, &(x, y)) in def_coords.iter().enumerate() {
            let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
            let p = &mut engine.state.players[r];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
        }

        engine.state.ball.position_m = [off_coords[0].0, off_coords[0].1, 1.0];
        engine
    }

    #[test]
    fn four_offball_attackers_evaluate_asynchronously_within_fixed_bounds() {
        let mut engine = setup_live_offense_engine(101);

        // Give each of the 4 off-ball players distinct fixed [t_min, t_max] envelopes.
        let custom_bounds = [
            CognitiveBounds {
                t_min_ticks: 2,
                t_max_ticks: 4,
                base_ticks: 3,
            },
            CognitiveBounds {
                t_min_ticks: 4,
                t_max_ticks: 7,
                base_ticks: 5,
            },
            CognitiveBounds {
                t_min_ticks: 6,
                t_max_ticks: 10,
                base_ticks: 8,
            },
            CognitiveBounds {
                t_min_ticks: 8,
                t_max_ticks: 12,
                base_ticks: 10,
            },
        ];

        let mut offball_rosters = [0u8; 4];
        for i in 0..4 {
            let slot = i + 1;
            let r = engine.state.team_states[0].active_lineup_slots[slot];
            offball_rosters[i] = r;
            let p = &mut engine.state.players[usize::from(r)];
            p.decision_clock = crate::decision::PlayerDecisionClock::new(custom_bounds[i]);
            p.decision_clock.next_eval_tick = 10;
        }

        // Handler (slot 0) must remain untouched.
        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.players[usize::from(handler_r)]
            .decision_clock
            .active_intent = PlayerIntent::None;

        let mut eval_ticks: [Vec<u32>; 4] = Default::default();
        for tick in 10..=45 {
            engine.state.sim_tick = tick;
            let was_due: [bool; 4] = std::array::from_fn(|i| {
                engine.state.players[usize::from(offball_rosters[i])]
                    .decision_clock
                    .is_due(tick)
            });

            engine.step_offball_decisions(0);

            for i in 0..4 {
                if was_due[i] {
                    eval_ticks[i].push(tick);
                    let clock =
                        engine.state.players[usize::from(offball_rosters[i])].decision_clock;
                    assert!(
                        matches!(clock.active_intent, PlayerIntent::OffBall(_)),
                        "off-ball slot {} should have committed an OffBall intent",
                        i + 1
                    );
                    assert!(
                        clock.last_cadence_ticks >= custom_bounds[i].t_min_ticks
                            && clock.last_cadence_ticks <= custom_bounds[i].t_max_ticks,
                        "cadence {} out of fixed bounds [{}, {}]",
                        clock.last_cadence_ticks,
                        custom_bounds[i].t_min_ticks,
                        custom_bounds[i].t_max_ticks
                    );
                }
            }
        }

        // Ball handler was never overwritten with an OffBall intent.
        assert_eq!(
            engine.state.players[usize::from(handler_r)]
                .decision_clock
                .active_intent,
            PlayerIntent::None
        );

        // Verify intervals strictly respect each player's fixed [t_min, t_max] and are asynchronous.
        for i in 0..4 {
            assert!(
                eval_ticks[i].len() >= 3,
                "expected multiple evaluations for off-ball player {}",
                i + 1
            );
            for w in eval_ticks[i].windows(2) {
                let delta = (w[1] - w[0]) as u8;
                assert!(
                    delta >= custom_bounds[i].t_min_ticks && delta <= custom_bounds[i].t_max_ticks,
                    "interval {} for player {} outside [{}, {}]",
                    delta,
                    i + 1,
                    custom_bounds[i].t_min_ticks,
                    custom_bounds[i].t_max_ticks
                );
            }
        }
        // Fastest player must evaluate strictly more often than slowest player.
        assert!(eval_ticks[0].len() > eval_ticks[3].len());

        // Event wake must respect each player's fixed t_min_ticks floor.
        engine.state.sim_tick = 50;
        engine.wake_offball_actors_on_event(0, true);
        for i in 0..4 {
            let clock = engine.state.players[usize::from(offball_rosters[i])].decision_clock;
            let wake = clock
                .pending_event_tick
                .expect("wake tick must be scheduled");
            assert!(
                wake >= 50 + u32::from(custom_bounds[i].t_min_ticks),
                "wake tick {} violated t_min floor {}",
                wake,
                custom_bounds[i].t_min_ticks
            );
            assert!(
                wake <= 50 + u32::from(custom_bounds[i].t_max_ticks),
                "wake tick {} exceeded t_max ceiling {}",
                wake,
                custom_bounds[i].t_max_ticks
            );
        }
    }

    #[test]
    fn legal_candidate_pruning_respects_phase_screen_and_corner_spacing() {
        let mut engine = setup_live_offense_engine(202);
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let r1 = engine.state.team_states[0].active_lineup_slots[1];
        let r2 = engine.state.team_states[0].active_lineup_slots[2];
        let r4 = engine.state.team_states[0].active_lineup_slots[4];

        // 1) Live offense: CutToRim, SpaceToCorner, SpaceToWing, SetBallScreen are available;
        //    CrashOffensiveGlass and TransitionGetBack are NOT.
        let live_actions = engine.build_offball_legal_actions(0, r1, attack_dir, false);
        let live_ids: Vec<&str> = live_actions.iter().map(|a| a.id.as_str()).collect();
        assert!(live_ids.contains(&"cut_to_rim"));
        assert!(live_ids.contains(&"space_corner_left"));
        assert!(live_ids.contains(&"space_corner_right"));
        assert!(live_ids.contains(&"backdoor_cut"));
        assert!(!live_ids.contains(&"crash_offensive_glass"));
        assert!(!live_ids.contains(&"transition_get_back"));

        // 2) Corner spacing deconfliction: if slot 1 targets left corner, slot 2 cannot also
        //    receive `space_corner_left`.
        engine.state.players[usize::from(r1)]
            .decision_clock
            .active_intent = PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left: true });
        let r2_actions = engine.build_offball_legal_actions(0, r2, attack_dir, false);
        let r2_ids: Vec<&str> = r2_actions.iter().map(|a| a.id.as_str()).collect();
        assert!(
            !r2_ids.contains(&"space_corner_left"),
            "left corner must be pruned when another teammate already targets it"
        );
        assert!(r2_ids.contains(&"space_corner_right"));

        // 3) Screen-release state: screener gets RollToRim / ShortRoll / PopToPerimeter.
        engine.state.players[usize::from(r4)]
            .decision_clock
            .active_intent = PlayerIntent::OffBall(OffBallIntent::SetBallScreen);
        let screen_actions = engine.build_offball_legal_actions(0, r4, attack_dir, false);
        let screen_ids: Vec<&str> = screen_actions.iter().map(|a| a.id.as_str()).collect();
        assert!(screen_ids.contains(&"roll_to_rim"));
        assert!(screen_ids.contains(&"short_roll"));
        assert!(screen_ids.contains(&"pop_to_perimeter"));

        // 4) Shot release / ShotInFlight: ONLY CrashOffensiveGlass & TransitionGetBack appear.
        engine.state.game_phase = GamePhase::ShotInFlight;
        engine.state.ball.ball_state = BallState::ShotFlight;
        let shot_actions = engine.build_offball_legal_actions(0, r1, attack_dir, true);
        let shot_ids: Vec<&str> = shot_actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            shot_ids,
            vec!["crash_offensive_glass", "transition_get_back"]
        );
    }

    struct ScriptedOffballProvider {
        id: String,
        action_for_roster: BTreeMap<u8, String>,
        batch_sizes: Arc<Mutex<Vec<usize>>>,
    }

    impl DecisionProvider for ScriptedOffballProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn decide(
            &self,
            input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            let roster = input.observation.actor_roster_idx.unwrap_or(0);
            let chosen = self
                .action_for_roster
                .get(&roster)
                .cloned()
                .unwrap_or_else(|| input.legal_actions[0].id.clone());
            Ok(DecisionOutput {
                action_id: chosen,
                confidence: Some(0.95),
                probabilities: None,
                rationale: Some("scripted override".to_string()),
                source: DecisionSource::Model {
                    profile_id: self.id.clone(),
                    protocol: "test_scripted".to_string(),
                    model_id: "unit_test_v1".to_string(),
                    latency_ms: 1,
                    input_tokens: None,
                    output_tokens: None,
                },
            })
        }

        fn decide_batch(
            &self,
            inputs: &[DecisionInput],
            rng_sample: &mut dyn FnMut() -> f64,
        ) -> Vec<Result<DecisionOutput, DecisionProviderError>> {
            self.batch_sizes.lock().unwrap().push(inputs.len());
            inputs.iter().map(|i| self.decide(i, rng_sample)).collect()
        }
    }

    #[test]
    fn custom_provider_override_illegal_fallback_and_deterministic_replay() {
        let batch_sizes = Arc::new(Mutex::new(Vec::new()));

        type OffballReplayOutcome = (
            [PlayerIntent; 4],
            [Option<[f64; 2]>; 4],
            Vec<DecisionRecord>,
            u8,
            u8,
        );
        let run_once = |seed: u64, batch_log: Arc<Mutex<Vec<usize>>>| -> OffballReplayOutcome {
            let mut engine = setup_live_offense_engine(seed);
            let r1 = engine.state.team_states[0].active_lineup_slots[1];
            let r2 = engine.state.team_states[0].active_lineup_slots[2];
            let r3 = engine.state.team_states[0].active_lineup_slots[3];
            let r4 = engine.state.team_states[0].active_lineup_slots[4];

            let mut script = BTreeMap::new();
            script.insert(r1, "backdoor_cut".to_string()); // valid override -> bridge kind=2
            script.insert(r2, "illegal_teleport_action".to_string()); // illegal -> fallback
            script.insert(r3, "space_corner_left".to_string()); // valid corner
            script.insert(r4, "space_corner_left".to_string()); // same-tick corner collision -> resolved

            let provider = Arc::new(ScriptedOffballProvider {
                id: "scripted_offball".to_string(),
                action_for_roster: script,
                batch_sizes: batch_log,
            });
            let mut router = DecisionRouter::default();
            router.set_scoped_provider(TeamSide::Home, DecisionKind::OffBallDecision, provider);
            engine.set_decision_router(router);

            for &r in &[r1, r2, r3, r4] {
                engine.state.players[usize::from(r)]
                    .decision_clock
                    .next_eval_tick = 10;
            }
            engine.state.sim_tick = 10;
            engine.step_offball_decisions(0);

            let intents = [r1, r2, r3, r4].map(|r| {
                engine.state.players[usize::from(r)]
                    .decision_clock
                    .active_intent
            });
            let targets = [r1, r2, r3, r4].map(|r| engine.offball_intent_target_xy(0, r));
            let tape = engine.decision_tape().to_vec();
            let r1_cut_kind = engine.state.players[usize::from(r1)].offball_cut_kind;
            let r1_cut_timer = engine.state.players[usize::from(r1)].offball_cut_timer_ds;
            (intents, targets, tape, r1_cut_kind, r1_cut_timer)
        };

        let (intents_a, targets_a, tape_a, cut_kind_a, cut_timer_a) =
            run_once(777, Arc::clone(&batch_sizes));
        let (intents_b, targets_b, tape_b, cut_kind_b, cut_timer_b) =
            run_once(777, Arc::new(Mutex::new(Vec::new())));

        // All 4 due actors sharing the same provider were dispatched in a single batch call.
        assert_eq!(*batch_sizes.lock().unwrap(), vec![4]);

        // Slot 1 accepted custom BackdoorCut override and updated legacy bridge fields.
        assert_eq!(
            intents_a[0],
            PlayerIntent::OffBall(OffBallIntent::BackdoorCut)
        );
        assert_eq!(cut_kind_a, 2);
        assert_eq!(cut_timer_a, 14);

        // Slot 2 fell back gracefully to a valid CodeDecisionProvider intent and logged ModelFallback.
        assert!(matches!(intents_a[1], PlayerIntent::OffBall(_)));
        assert_eq!(tape_a.len(), 4);
        assert!(matches!(
            tape_a[1].source,
            DecisionSource::ModelFallback { .. }
        ));

        // Slot 3 and Slot 4 cannot both target the same left corner.
        assert_eq!(
            intents_a[2],
            PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left: true })
        );
        assert_ne!(
            intents_a[3],
            PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left: true })
        );

        // Every active OffBallIntent projects to a valid finite court target coordinate.
        for t in targets_a {
            let xy = t.expect("active OffBallIntent must yield target xy");
            assert!(xy[0].is_finite() && xy[1].is_finite());
        }

        // Exact deterministic replay across identical seeds.
        assert_eq!(intents_a, intents_b);
        assert_eq!(targets_a, targets_b);
        assert_eq!(tape_a, tape_b);
        assert_eq!(cut_kind_a, cut_kind_b);
        assert_eq!(cut_timer_a, cut_timer_b);
    }

    #[test]
    fn offball_intent_target_xy_respects_attack_direction() {
        let mut engine = setup_live_offense_engine(303);
        let r1 = engine.state.team_states[0].active_lineup_slots[1];
        engine.state.players[usize::from(r1)]
            .decision_clock
            .active_intent = PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left: true });

        engine.state.quarter = 1; // attack_dir = +1.0
        let dir_q1 = crate::rules::attack_direction(engine.state.quarter, 0);
        let xy_q1 = engine.offball_intent_target_xy(0, r1).unwrap();
        assert_eq!(xy_q1[0].signum(), dir_q1);

        engine.state.quarter = 3; // attack_dir flips in second half
        let dir_q3 = crate::rules::attack_direction(engine.state.quarter, 0);
        assert_eq!(dir_q3, -dir_q1);
        let xy_q3 = engine.offball_intent_target_xy(0, r1).unwrap();
        assert_eq!(xy_q3[0].signum(), dir_q3);
        assert!((xy_q1[0] + xy_q3[0]).abs() < 1.0e-9);
        assert!((xy_q1[1] + xy_q3[1]).abs() < 1.0e-9);

        // TransitionGetBack targets the opposite (defensive) half of the court.
        engine.state.players[usize::from(r1)]
            .decision_clock
            .active_intent = PlayerIntent::OffBall(OffBallIntent::TransitionGetBack);
        let back_xy = engine.offball_intent_target_xy(0, r1).unwrap();
        assert_eq!(back_xy[0].signum(), -dir_q3);
    }
}
