//! Subjective gray-zone officiating decision system (Phase 4a).
//!
//! Objective hard rules (out-of-bounds, 24s shot clock, 8s backcourt, backcourt
//! violation, traveling) stay strictly in L2 (`rules_commit` / `rules`).
//! Subjective gray-zone contact and review situations are modeled as structured
//! `GrayZoneContactEvent` records adjudicated through the unified
//! `DecisionProvider` pipeline (`DecisionKind::RefereeCall`).

#![allow(dead_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::decision::{DecisionKind, LegalAction, RefereeProfile};
use crate::engine::SimulationEngine;
use crate::enums::ROSTER_IDX_NONE;

/// Minimum allowed referee whistle reaction delay in ticks (0.1s).
pub(in crate::engine) const MIN_WHISTLE_REACTION_TICKS: u8 = 1;
/// Maximum allowed referee whistle reaction delay in ticks (0.3s).
pub(in crate::engine) const MAX_WHISTLE_REACTION_TICKS: u8 = 3;
/// Radius around a contact point within which nearby players occlude the referee's view.
const REFEREE_OCCLUSION_RADIUS_M: f64 = 2.0;
/// View-confidence reduction per additional player beyond the two involved in contact.
const REFEREE_OCCLUSION_STEP: f32 = 0.12;
/// Floor for referee view confidence under heavy paint congestion.
const REFEREE_MIN_VIEW_CONFIDENCE: f32 = 0.25;
/// Defender speed threshold (m/s) below which feet are treated as legally set for a charge.
const SET_GUARDING_POSITION_SPEED_M_S: f64 = 0.6;

/// Categories of subjective officiating gray zones routed through `DecisionKind::RefereeCall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::engine) enum GrayZoneKind {
    BlockOrCharge,
    ShootingContact,
    MovingScreen,
    Continuation,
    ChallengeReview,
}

impl GrayZoneKind {
    pub(in crate::engine) const fn as_str(self) -> &'static str {
        match self {
            Self::BlockOrCharge => "block_or_charge",
            Self::ShootingContact => "shooting_contact",
            Self::MovingScreen => "moving_screen",
            Self::Continuation => "continuation",
            Self::ChallengeReview => "challenge_review",
        }
    }

    pub(in crate::engine) const fn instruction(self) -> &'static str {
        match self {
            Self::BlockOrCharge => {
                "Adjudicate a drive contact gray zone: call blocking foul, charging foul, or play on."
            }
            Self::ShootingContact => {
                "Adjudicate marginal contact on a shooting attempt: call shooting foul or play on."
            }
            Self::MovingScreen => {
                "Adjudicate a physical screen gray zone: call illegal moving screen or play on."
            }
            Self::Continuation => {
                "Adjudicate shooting motion continuation after a foul: award continuation or rule on the floor."
            }
            Self::ChallengeReview => {
                "Adjudicate a coach's challenge replay review: uphold the on-court call or overturn it."
            }
        }
    }

    pub(in crate::engine) const fn is_legal_verdict(self, verdict: RefereeVerdict) -> bool {
        match self {
            Self::BlockOrCharge => matches!(
                verdict,
                RefereeVerdict::BlockFoul | RefereeVerdict::ChargeFoul | RefereeVerdict::PlayOn
            ),
            Self::ShootingContact => matches!(
                verdict,
                RefereeVerdict::ShootingFoul | RefereeVerdict::PlayOn
            ),
            Self::MovingScreen => matches!(
                verdict,
                RefereeVerdict::IllegalScreen | RefereeVerdict::PlayOn
            ),
            Self::Continuation => matches!(
                verdict,
                RefereeVerdict::ContinuationGood | RefereeVerdict::NoContinuation
            ),
            Self::ChallengeReview => matches!(
                verdict,
                RefereeVerdict::UpholdCall | RefereeVerdict::OverturnCall
            ),
        }
    }
}

/// Pending or active subjective gray-zone contact event scheduled with realistic reaction lag.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(in crate::engine) struct GrayZoneContactEvent {
    pub trigger_tick: u32,
    pub due_tick: u32,
    pub kind: GrayZoneKind,
    pub offense_roster_idx: u8,
    pub defense_roster_idx: u8,
    pub contact_intensity: f64,
    pub view_confidence: f32,
    pub team_idx: usize,
}

impl GrayZoneContactEvent {
    /// Construct a `GrayZoneContactEvent` with `due_tick` bounded by `whistle_reaction_ticks.clamp(1, 3)`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn new(
        trigger_tick: u32,
        referee_profile: &RefereeProfile,
        kind: GrayZoneKind,
        offense_roster_idx: u8,
        defense_roster_idx: u8,
        contact_intensity: f64,
        view_confidence: f32,
        team_idx: usize,
    ) -> Self {
        let reaction_ticks = referee_profile
            .whistle_reaction_ticks
            .clamp(MIN_WHISTLE_REACTION_TICKS, MAX_WHISTLE_REACTION_TICKS);
        Self {
            trigger_tick,
            due_tick: trigger_tick.saturating_add(u32::from(reaction_ticks)),
            kind,
            offense_roster_idx,
            defense_roster_idx,
            contact_intensity: contact_intensity.clamp(0.0, 1.0),
            view_confidence: view_confidence.clamp(0.0, 1.0),
            team_idx,
        }
    }

    pub(in crate::engine) const fn is_due(&self, current_tick: u32) -> bool {
        current_tick >= self.due_tick
    }
}

/// Official verdict returned after adjudicating a subjective gray-zone event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::engine) enum RefereeVerdict {
    BlockFoul,
    ChargeFoul,
    ShootingFoul,
    IllegalScreen,
    ContinuationGood,
    NoContinuation,
    UpholdCall,
    OverturnCall,
    PlayOn,
}

impl RefereeVerdict {
    pub(in crate::engine) const fn as_action_id(self) -> &'static str {
        match self {
            Self::BlockFoul => "block_foul",
            Self::ChargeFoul => "charge_foul",
            Self::ShootingFoul => "shooting_foul",
            Self::IllegalScreen => "illegal_screen",
            Self::ContinuationGood => "continuation_good",
            Self::NoContinuation => "no_continuation",
            Self::UpholdCall => "uphold_call",
            Self::OverturnCall => "overturn_call",
            Self::PlayOn => "play_on",
        }
    }

    pub(in crate::engine) fn from_action_id(action_id: &str) -> Option<Self> {
        match action_id {
            "block_foul" => Some(Self::BlockFoul),
            "charge_foul" => Some(Self::ChargeFoul),
            "shooting_foul" => Some(Self::ShootingFoul),
            "illegal_screen" => Some(Self::IllegalScreen),
            "continuation_good" => Some(Self::ContinuationGood),
            "no_continuation" => Some(Self::NoContinuation),
            "uphold_call" => Some(Self::UpholdCall),
            "overturn_call" => Some(Self::OverturnCall),
            "play_on" => Some(Self::PlayOn),
            _ => None,
        }
    }

    pub(in crate::engine) const fn is_foul(self) -> bool {
        matches!(
            self,
            Self::BlockFoul | Self::ChargeFoul | Self::ShootingFoul | Self::IllegalScreen
        )
    }
}

fn make_legal_action(
    verdict: RefereeVerdict,
    label: &str,
    description: &str,
    code_score: f64,
) -> LegalAction {
    LegalAction {
        id: verdict.as_action_id().to_string(),
        label: label.to_string(),
        description: description.to_string(),
        code_score: Some(code_score),
    }
}

fn best_scored_verdict(
    legal_actions: &[LegalAction],
    default_verdict: RefereeVerdict,
) -> RefereeVerdict {
    legal_actions
        .iter()
        .max_by(|a, b| {
            a.code_score
                .unwrap_or(f64::NEG_INFINITY)
                .total_cmp(&b.code_score.unwrap_or(f64::NEG_INFINITY))
        })
        .and_then(|action| RefereeVerdict::from_action_id(&action.id))
        .unwrap_or(default_verdict)
}

impl SimulationEngine {
    /// Deterministic sightline confidence in `[0.25, 1.0]` based on how many active
    /// on-court players stand within 2.0m of the contact point `(x_m, y_m)`.
    pub(in crate::engine) fn compute_referee_view_confidence(&self, x_m: f64, y_m: f64) -> f32 {
        let mut nearby_players: u32 = 0;
        for t in 0..2 {
            for slot in 0..5 {
                let roster_idx = self.state.team_states[t].active_lineup_slots[slot];
                if roster_idx == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &self.state.players[usize::from(roster_idx)];
                if libm::hypot(p.x_m - x_m, p.y_m - y_m) <= REFEREE_OCCLUSION_RADIUS_M {
                    nearby_players += 1;
                }
            }
        }
        let extra_occluders = nearby_players.saturating_sub(2) as f32;
        (1.0_f32 - REFEREE_OCCLUSION_STEP * extra_occluders)
            .clamp(REFEREE_MIN_VIEW_CONFIDENCE, 1.0_f32)
    }

    /// Adjudicate a subjective gray-zone officiating event via the unified `DecisionRouter`
    /// (`DecisionKind::RefereeCall` -> `DecisionRouter::referee_provider()`).
    ///
    /// Builds 2–3 legal `LegalAction` candidates with deterministic `code_score` values driven
    /// by `self.referee_profile.strictness`, `event.contact_intensity`, and `event.view_confidence`.
    /// Falls back gracefully to the highest-scored built-in verdict if the provider errors or
    /// returns an illegal `action_id`.
    pub(in crate::engine) fn adjudicate_gray_zone(
        &mut self,
        event: &GrayZoneContactEvent,
    ) -> RefereeVerdict {
        let strictness = f64::from(self.referee_profile.strictness).clamp(0.0, 1.0);
        let intensity = event.contact_intensity.clamp(0.0, 1.0);
        let view = f64::from(event.view_confidence).clamp(0.0, 1.0);

        // Monotonic whistle scoring:
        // `foul_base - play_on_base = 1.10 * intensity + 0.90 * strictness + 0.30 * view - 1.40`
        // Higher strictness, heavier contact, and clearer view all increase foul propensity.
        let foul_base = 0.55 * intensity + 0.45 * strictness + 0.15 * view - 0.15;
        let play_on_base =
            0.55 * (1.0 - intensity) + 0.45 * (1.0 - strictness) + 0.15 * (1.0 - view) + 0.10;

        let defender_speed = self
            .state
            .players
            .get(usize::from(event.defense_roster_idx))
            .map(|p| libm::hypot(p.vx_m_s, p.vy_m_s))
            .unwrap_or(1.0);

        let (block_bias, charge_bias) = if defender_speed <= SET_GUARDING_POSITION_SPEED_M_S {
            (-0.04, 0.08)
        } else {
            (0.06, -0.06)
        };
        let cont_good = 0.50 * (1.0 - intensity) + 0.35 * view + 0.25 * (1.0 - strictness);
        let no_cont = 0.50 * intensity + 0.20 * (1.0 - view) + 0.35 * strictness;
        let uphold = 0.55 * intensity + 0.25 * strictness + 0.35 * (1.0 - view) + 0.10;
        let overturn = 0.55 * (1.0 - intensity) + 0.25 * (1.0 - strictness) + 0.45 * view;

        // Compute deterministic fallback verdict on the stack with zero heap allocations.
        let fallback_verdict = match event.kind {
            GrayZoneKind::BlockOrCharge => [
                (RefereeVerdict::BlockFoul, foul_base + block_bias),
                (RefereeVerdict::ChargeFoul, foul_base + charge_bias),
                (RefereeVerdict::PlayOn, play_on_base),
            ]
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(RefereeVerdict::PlayOn, |(v, _)| v),
            GrayZoneKind::ShootingContact => [
                (RefereeVerdict::ShootingFoul, foul_base),
                (RefereeVerdict::PlayOn, play_on_base),
            ]
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(RefereeVerdict::PlayOn, |(v, _)| v),
            GrayZoneKind::MovingScreen => [
                (RefereeVerdict::IllegalScreen, foul_base - 0.05),
                (RefereeVerdict::PlayOn, play_on_base + 0.05),
            ]
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(RefereeVerdict::PlayOn, |(v, _)| v),
            GrayZoneKind::Continuation => [
                (RefereeVerdict::ContinuationGood, cont_good),
                (RefereeVerdict::NoContinuation, no_cont),
            ]
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(RefereeVerdict::NoContinuation, |(v, _)| v),
            GrayZoneKind::ChallengeReview => [
                (RefereeVerdict::UpholdCall, uphold),
                (RefereeVerdict::OverturnCall, overturn),
            ]
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(RefereeVerdict::UpholdCall, |(v, _)| v),
        };

        // Fast path: zero heap allocations when no custom referee provider and no tape recording.
        let team_idx = event.team_idx.min(1);
        if !self
            .decision_router
            .should_invoke(Self::policy_side(team_idx), DecisionKind::RefereeCall)
        {
            return fallback_verdict;
        }

        let legal_actions = match event.kind {
            GrayZoneKind::BlockOrCharge => vec![
                make_legal_action(
                    RefereeVerdict::BlockFoul,
                    "Blocking Foul",
                    "Call defensive blocking foul on defender arriving late to the spot",
                    foul_base + block_bias,
                ),
                make_legal_action(
                    RefereeVerdict::ChargeFoul,
                    "Charging Foul",
                    "Call offensive charging foul against ball-handler dislodging a set defender",
                    foul_base + charge_bias,
                ),
                make_legal_action(
                    RefereeVerdict::PlayOn,
                    "Play On",
                    "Rule marginal drive contact incidental and allow play to continue",
                    play_on_base,
                ),
            ],
            GrayZoneKind::ShootingContact => vec![
                make_legal_action(
                    RefereeVerdict::ShootingFoul,
                    "Shooting Foul",
                    "Call defensive shooting foul on contact affecting the shooter's rhythm",
                    foul_base,
                ),
                make_legal_action(
                    RefereeVerdict::PlayOn,
                    "Play On",
                    "Rule contest contact marginal and let the shot stand without a whistle",
                    play_on_base,
                ),
            ],
            GrayZoneKind::MovingScreen => vec![
                make_legal_action(
                    RefereeVerdict::IllegalScreen,
                    "Illegal Screen",
                    "Call offensive moving/illegal screen for widening stance or shifting into path",
                    foul_base - 0.05,
                ),
                make_legal_action(
                    RefereeVerdict::PlayOn,
                    "Play On",
                    "Allow physical screening contact and continue live play",
                    play_on_base + 0.05,
                ),
            ],
            GrayZoneKind::Continuation => vec![
                make_legal_action(
                    RefereeVerdict::ContinuationGood,
                    "Continuation Good",
                    "Shooter had already gathered into shooting motion; count basket / shooting foul",
                    cont_good,
                ),
                make_legal_action(
                    RefereeVerdict::NoContinuation,
                    "No Continuation",
                    "Contact occurred prior to gather; rule foul on the floor",
                    no_cont,
                ),
            ],
            GrayZoneKind::ChallengeReview => vec![
                make_legal_action(
                    RefereeVerdict::UpholdCall,
                    "Uphold Call",
                    "Insufficient conclusive evidence to overturn; on-court ruling stands",
                    uphold,
                ),
                make_legal_action(
                    RefereeVerdict::OverturnCall,
                    "Overturn Call",
                    "Clear and conclusive evidence contradicts the initial ruling; overturn call",
                    overturn,
                ),
            ],
        };

        let mut context = BTreeMap::new();
        context.insert(
            "gray_zone_kind".to_string(),
            event.kind.as_str().to_string(),
        );
        context.insert("trigger_tick".to_string(), event.trigger_tick.to_string());
        context.insert("due_tick".to_string(), event.due_tick.to_string());
        context.insert(
            "offense_roster_idx".to_string(),
            event.offense_roster_idx.to_string(),
        );
        context.insert(
            "defense_roster_idx".to_string(),
            event.defense_roster_idx.to_string(),
        );
        context.insert("contact_intensity".to_string(), format!("{intensity:.3}"));
        context.insert("view_confidence".to_string(), format!("{view:.3}"));
        context.insert("referee_strictness".to_string(), format!("{strictness:.3}"));

        let mut rng_sample = || 0.5;
        if let Some(chosen_id) = self.invoke_decision(
            event.team_idx.min(1),
            DecisionKind::RefereeCall,
            None,
            event.kind.instruction(),
            legal_actions,
            context,
            &mut rng_sample,
        ) {
            if let Some(verdict) = RefereeVerdict::from_action_id(&chosen_id) {
                if event.kind.is_legal_verdict(verdict) {
                    return verdict;
                }
            }
        }

        fallback_verdict
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::decision::{
        DecisionInput, DecisionOutput, DecisionProvider, DecisionProviderError, DecisionRouter,
        DecisionSource,
    };
    use crate::model::NullSimSink;
    use crate::test_common as common;

    fn make_engine() -> SimulationEngine {
        let spec = common::make_init_spec(2026);
        let mut sink = NullSimSink;
        SimulationEngine::new(&spec, &mut sink).expect("engine init")
    }

    struct FixedActionProvider {
        id: &'static str,
        action_id: &'static str,
    }

    impl DecisionProvider for FixedActionProvider {
        fn id(&self) -> &str {
            self.id
        }

        fn decide(
            &self,
            _input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            Ok(DecisionOutput {
                action_id: self.action_id.to_string(),
                confidence: Some(0.95),
                probabilities: None,
                rationale: Some("custom referee override".to_string()),
                source: DecisionSource::Code {
                    provider_id: self.id.to_string(),
                },
            })
        }
    }

    struct FailingProvider;

    impl DecisionProvider for FailingProvider {
        fn id(&self) -> &str {
            "failing_ref_provider"
        }

        fn decide(
            &self,
            _input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            Err(DecisionProviderError::Transport(
                "simulated referee model timeout".to_string(),
            ))
        }
    }

    #[test]
    fn strictness_monotonicity_calls_more_fouls_than_playoff_lenient() {
        let kinds = [
            GrayZoneKind::BlockOrCharge,
            GrayZoneKind::ShootingContact,
            GrayZoneKind::MovingScreen,
        ];
        let intensities = [0.15, 0.25, 0.35, 0.45, 0.55, 0.65, 0.75, 0.85, 0.95];

        let mut strict_engine = make_engine();
        strict_engine.referee_profile = RefereeProfile {
            strictness: 0.90,
            whistle_reaction_ticks: 2,
        };

        let mut lenient_engine = make_engine();
        lenient_engine.referee_profile = RefereeProfile {
            strictness: 0.15,
            whistle_reaction_ticks: 2,
        };

        for kind in kinds {
            let mut strict_fouls = 0usize;
            let mut lenient_fouls = 0usize;

            for &intensity in &intensities {
                let strict_ev = GrayZoneContactEvent::new(
                    100,
                    &strict_engine.referee_profile,
                    kind,
                    0,
                    5,
                    intensity,
                    0.95,
                    0,
                );
                let lenient_ev = GrayZoneContactEvent::new(
                    100,
                    &lenient_engine.referee_profile,
                    kind,
                    0,
                    5,
                    intensity,
                    0.95,
                    0,
                );

                let strict_v = strict_engine.adjudicate_gray_zone(&strict_ev);
                let lenient_v = lenient_engine.adjudicate_gray_zone(&lenient_ev);

                assert!(kind.is_legal_verdict(strict_v));
                assert!(kind.is_legal_verdict(lenient_v));
                if lenient_v.is_foul() {
                    assert!(
                        strict_v.is_foul(),
                        "monotonicity violated for {kind:?} at intensity {intensity}: lenient called {lenient_v:?} while strict called {strict_v:?}"
                    );
                }
                if strict_v.is_foul() {
                    strict_fouls += 1;
                }
                if lenient_v.is_foul() {
                    lenient_fouls += 1;
                }
            }

            assert!(
                strict_fouls > lenient_fouls,
                "expected strict referee ({strict_fouls}) to call more fouls than lenient ({lenient_fouls}) for {kind:?}"
            );
        }
    }

    #[test]
    fn custom_referee_provider_override_and_graceful_fallback() {
        let mut engine = make_engine();
        engine.referee_profile = RefereeProfile {
            strictness: 0.15,
            whistle_reaction_ticks: 2,
        };

        // Under lenient strictness and light contact, built-in default rules PlayOn.
        let event = GrayZoneContactEvent::new(
            200,
            &engine.referee_profile,
            GrayZoneKind::ShootingContact,
            0,
            5,
            0.35,
            0.90,
            0,
        );
        let baseline = engine.adjudicate_gray_zone(&event);
        assert_eq!(baseline, RefereeVerdict::PlayOn);

        // 1. Valid custom referee provider overrides the verdict to ShootingFoul.
        let mut router = DecisionRouter::default();
        router.set_referee_provider(Arc::new(FixedActionProvider {
            id: "custom_ref_strict",
            action_id: "shooting_foul",
        }));
        engine.set_decision_router(router);

        let overridden = engine.adjudicate_gray_zone(&event);
        assert_eq!(overridden, RefereeVerdict::ShootingFoul);
        let last_record = engine
            .decision_tape()
            .last()
            .expect("recorded referee decision");
        assert_eq!(last_record.kind, DecisionKind::RefereeCall);
        assert_eq!(last_record.action_id, "shooting_foul");

        // 2. Illegal action_id falls back gracefully to deterministic baseline (PlayOn).
        let mut illegal_router = DecisionRouter::default();
        illegal_router.set_referee_provider(Arc::new(FixedActionProvider {
            id: "bad_ref_provider",
            action_id: "flagrant_three_imaginary",
        }));
        engine.set_decision_router(illegal_router);

        let fallback_illegal = engine.adjudicate_gray_zone(&event);
        assert_eq!(fallback_illegal, baseline);
        assert!(matches!(
            engine
                .decision_tape()
                .last()
                .expect("fallback record")
                .source,
            DecisionSource::ModelFallback { .. }
        ));

        // 3. Cross-kind action_id (valid enum variant, illegal for ShootingContact) falls back.
        let mut wrong_kind_router = DecisionRouter::default();
        wrong_kind_router.set_referee_provider(Arc::new(FixedActionProvider {
            id: "wrong_kind_ref",
            action_id: "illegal_screen",
        }));
        engine.set_decision_router(wrong_kind_router);

        let fallback_wrong_kind = engine.adjudicate_gray_zone(&event);
        assert_eq!(fallback_wrong_kind, baseline);

        // 4. Provider transport error falls back gracefully to deterministic baseline.
        let mut error_router = DecisionRouter::default();
        error_router.set_referee_provider(Arc::new(FailingProvider));
        engine.set_decision_router(error_router);

        let fallback_err = engine.adjudicate_gray_zone(&event);
        assert_eq!(fallback_err, baseline);
        assert!(matches!(
            engine
                .decision_tape()
                .last()
                .expect("error fallback record")
                .source,
            DecisionSource::ModelFallback { .. }
        ));
    }

    #[test]
    fn whistle_reaction_ticks_bounds_and_deterministic_view_confidence() {
        // Delay bounds: whistle_reaction_ticks must clamp strictly into 1..=3.
        let zero_lag = RefereeProfile {
            strictness: 0.5,
            whistle_reaction_ticks: 0,
        };
        let mid_lag = RefereeProfile {
            strictness: 0.5,
            whistle_reaction_ticks: 2,
        };
        let huge_lag = RefereeProfile {
            strictness: 0.5,
            whistle_reaction_ticks: 9,
        };

        let ev_zero =
            GrayZoneContactEvent::new(50, &zero_lag, GrayZoneKind::MovingScreen, 1, 6, 0.6, 0.8, 0);
        let ev_mid =
            GrayZoneContactEvent::new(50, &mid_lag, GrayZoneKind::MovingScreen, 1, 6, 0.6, 0.8, 0);
        let ev_huge =
            GrayZoneContactEvent::new(50, &huge_lag, GrayZoneKind::MovingScreen, 1, 6, 0.6, 0.8, 0);

        assert_eq!(ev_zero.due_tick, 51);
        assert!(!ev_zero.is_due(50));
        assert!(ev_zero.is_due(51));
        assert_eq!(ev_mid.due_tick, 52);
        assert_eq!(ev_huge.due_tick, 53);

        // Deterministic view_confidence from nearby player occlusion within 2.0m.
        let mut engine = make_engine();

        // Spread all 10 active players far from (10.0, 0.0).
        for t in 0..2 {
            for slot in 0..5 {
                let r = engine.state.team_states[t].active_lineup_slots[slot];
                if r != ROSTER_IDX_NONE {
                    let p = &mut engine.state.players[usize::from(r)];
                    p.x_m = -10.0;
                    p.y_m = 5.0;
                }
            }
        }
        let open_conf_a = engine.compute_referee_view_confidence(10.0, 0.0);
        let open_conf_b = engine.compute_referee_view_confidence(10.0, 0.0);
        assert_eq!(open_conf_a.to_bits(), open_conf_b.to_bits());
        assert_eq!(open_conf_a, 1.0);

        // Place 2 players at contact point -> still unobstructed (1.0).
        let r0 = engine.state.team_states[0].active_lineup_slots[0];
        let r5 = engine.state.team_states[1].active_lineup_slots[0];
        engine.state.players[usize::from(r0)].x_m = 10.0;
        engine.state.players[usize::from(r0)].y_m = 0.0;
        engine.state.players[usize::from(r5)].x_m = 10.4;
        engine.state.players[usize::from(r5)].y_m = 0.2;
        let two_player_conf = engine.compute_referee_view_confidence(10.0, 0.0);
        assert_eq!(two_player_conf, 1.0);

        // Pack 6 more players within 2.0m -> occlusion reduces view_confidence monotonically.
        for t in 0..2 {
            for slot in 1..4 {
                let r = engine.state.team_states[t].active_lineup_slots[slot];
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = 10.0 + 0.3 * (slot as f64);
                p.y_m = if t == 0 { 0.5 } else { -0.5 };
            }
        }
        let crowded_conf_a = engine.compute_referee_view_confidence(10.0, 0.0);
        let crowded_conf_b = engine.compute_referee_view_confidence(10.0, 0.0);
        assert_eq!(crowded_conf_a.to_bits(), crowded_conf_b.to_bits());
        assert!(
            crowded_conf_a < two_player_conf && crowded_conf_a >= REFEREE_MIN_VIEW_CONFIDENCE,
            "expected crowded confidence ({crowded_conf_a}) in [{REFEREE_MIN_VIEW_CONFIDENCE}, 1.0)"
        );
    }

    #[test]
    fn continuation_and_challenge_review_return_legal_verdicts() {
        let mut engine = make_engine();

        let cont_ev = GrayZoneContactEvent::new(
            300,
            &engine.referee_profile,
            GrayZoneKind::Continuation,
            0,
            5,
            0.20,
            0.95,
            0,
        );
        let cont_v = engine.adjudicate_gray_zone(&cont_ev);
        assert_eq!(cont_v, RefereeVerdict::ContinuationGood);

        let clear_overturn_ev = GrayZoneContactEvent::new(
            310,
            &engine.referee_profile,
            GrayZoneKind::ChallengeReview,
            0,
            5,
            0.10,
            0.98,
            0,
        );
        assert_eq!(
            engine.adjudicate_gray_zone(&clear_overturn_ev),
            RefereeVerdict::OverturnCall
        );

        let unclear_uphold_ev = GrayZoneContactEvent::new(
            320,
            &engine.referee_profile,
            GrayZoneKind::ChallengeReview,
            0,
            5,
            0.85,
            0.30,
            0,
        );
        assert_eq!(
            engine.adjudicate_gray_zone(&unclear_uphold_ev),
            RefereeVerdict::UpholdCall
        );
    }
}
