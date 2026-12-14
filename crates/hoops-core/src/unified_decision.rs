//! Unified, single-path decision interface for all basketball decisions.
//!
//! Every decision point receives a structured, serializable `DecisionInput`
//! (observable court state + engine-filtered `legal_actions`) and returns a
//! structured `DecisionOutput`. Built-in code heuristics (`CodeDecisionProvider`),
//! external AI/LLM/SystemOne decision models (`ModelDecisionProvider` in `hoops-server`),
//! and deterministic replay tapes (`ReplayTapeDecisionProvider`) all implement the
//! exact same `DecisionProvider` trait with zero legacy fallback branches.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::decision::TeamSide;

/// Six high-level basketball decision domains spanning coaching and on-court play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// Coach: offensive play / transition call at possession start.
    PlayCall,
    /// Coach: defensive coverage / matchup scheme adjustment.
    DefenseScheme,
    /// Coach: timeout, substitution rotation, challenge, or intentional foul.
    GameManagement,
    /// Player: ball-handler action (shoot, drive, pass, hold, follow play).
    OnBallDecision,
    /// Player: off-ball movement, cut, screen, pop, or spacing action.
    OffBallDecision,
    /// Player: defensive contest, switch, help, or rebound crash reaction.
    DefensiveReaction,
}

impl DecisionKind {
    pub const ALL: [Self; 6] = [
        Self::PlayCall,
        Self::DefenseScheme,
        Self::GameManagement,
        Self::OnBallDecision,
        Self::OffBallDecision,
        Self::DefensiveReaction,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlayCall => "play_call",
            Self::DefenseScheme => "defense_scheme",
            Self::GameManagement => "game_management",
            Self::OnBallDecision => "on_ball_decision",
            Self::OffBallDecision => "off_ball_decision",
            Self::DefensiveReaction => "defensive_reaction",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }
}

/// Publicly observable snapshot of an on-court player.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservedPlayer {
    pub roster_idx: u8,
    pub slot: u8,
    pub is_offense: bool,
    pub has_ball: bool,
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub stamina: f64,
    pub personal_fouls: u8,
    pub action_state: String,
}

/// Strictly observable court state passed to every `DecisionProvider`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourtObservation {
    pub tick: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub shot_clock_ds: Option<u16>,
    pub home_score: u16,
    pub away_score: u16,
    pub side: TeamSide,
    pub actor_roster_idx: Option<u8>,
    pub attack_direction: f64,
    pub ball_xyz_m: [f64; 3],
    pub active_play_id: Option<String>,
    pub players: Vec<ObservedPlayer>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
}

/// Engine-validated legal candidate action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegalAction {
    /// Stable unique option key within this decision (e.g. `"shoot"`, `"pass_slot_2"`, `"play_101"`).
    pub id: String,
    /// Short human-readable label.
    pub label: String,
    /// Natural-language tactical description sent to decision models (`criteria` in System One).
    pub description: String,
    /// Optional code-computed heuristic score used exclusively by `CodeDecisionProvider`.
    /// External model adapters strip this field before sending state to the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_score: Option<f64>,
}

/// Unified structured input for every decision call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionInput {
    pub kind: DecisionKind,
    pub instruction: String,
    pub observation: CourtObservation,
    pub legal_actions: Vec<LegalAction>,
}

impl DecisionInput {
    /// Returns a model-safe copy with internal `code_score` hints stripped.
    pub fn sanitized_for_model(&self) -> Self {
        let mut copy = self.clone();
        for action in &mut copy.legal_actions {
            action.code_score = None;
        }
        copy
    }
}

/// Provenance metadata for auditing and UI replay display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionSource {
    Code {
        provider_id: String,
    },
    Model {
        profile_id: String,
        protocol: String,
        model_id: String,
        latency_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
    },
    ReplayTape {
        original_provider: String,
    },
    ModelFallback {
        profile_id: String,
        reason: String,
    },
}

/// Unified structured decision returned by any `DecisionProvider`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionOutput {
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<BTreeMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub source: DecisionSource,
}

#[derive(Debug, Error)]
pub enum DecisionProviderError {
    #[error("no legal actions provided")]
    EmptyCandidates,
    #[error("provider returned illegal action_id '{0}'")]
    IllegalAction(String),
    #[error("model transport error: {0}")]
    Transport(String),
    #[error("model protocol/parse error: {0}")]
    Protocol(String),
}

/// Single unified decision interface implemented by code heuristics, external models,
/// and deterministic replay tapes alike.
pub trait DecisionProvider: Send + Sync {
    fn id(&self) -> &str;

    fn decide(
        &self,
        input: &DecisionInput,
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError>;
}

/// Built-in deterministic code decision provider.
/// Uses the exact same `DecisionProvider` interface as external models.
#[derive(Debug, Clone)]
pub struct CodeDecisionProvider {
    provider_id: String,
    temperature: f64,
    use_argmax: bool,
}

impl Default for CodeDecisionProvider {
    fn default() -> Self {
        Self {
            provider_id: "code_default".to_string(),
            temperature: 0.18,
            use_argmax: true,
        }
    }
}

impl CodeDecisionProvider {
    pub fn new(provider_id: impl Into<String>, temperature: f64, use_argmax: bool) -> Self {
        Self {
            provider_id: provider_id.into(),
            temperature: temperature.max(0.02),
            use_argmax,
        }
    }
}

impl DecisionProvider for CodeDecisionProvider {
    fn id(&self) -> &str {
        &self.provider_id
    }

    fn decide(
        &self,
        input: &DecisionInput,
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError> {
        if input.legal_actions.is_empty() {
            return Err(DecisionProviderError::EmptyCandidates);
        }
        if input.legal_actions.len() == 1 {
            let only = &input.legal_actions[0];
            return Ok(DecisionOutput {
                action_id: only.id.clone(),
                confidence: Some(1.0),
                probabilities: None,
                rationale: None,
                source: DecisionSource::Code {
                    provider_id: self.provider_id.clone(),
                },
            });
        }

        let max_score = input
            .legal_actions
            .iter()
            .map(|a| a.code_score.unwrap_or(0.0))
            .fold(f64::NEG_INFINITY, f64::max);

        if self.use_argmax {
            let best = input
                .legal_actions
                .iter()
                .max_by(|a, b| {
                    a.code_score
                        .unwrap_or(0.0)
                        .total_cmp(&b.code_score.unwrap_or(0.0))
                })
                .ok_or(DecisionProviderError::EmptyCandidates)?;
            return Ok(DecisionOutput {
                action_id: best.id.clone(),
                confidence: Some(1.0),
                probabilities: None,
                rationale: None,
                source: DecisionSource::Code {
                    provider_id: self.provider_id.clone(),
                },
            });
        }

        let mut weights = Vec::with_capacity(input.legal_actions.len());
        let mut sum_w = 0.0;
        for action in &input.legal_actions {
            let score = action.code_score.unwrap_or(0.0);
            let w = libm::exp(((score - max_score) / self.temperature).clamp(-20.0, 0.0));
            weights.push(w);
            sum_w += w;
        }
        let u = rng_sample().clamp(0.0, 0.999_999_999);
        let mut chosen_idx = 0usize;
        if sum_w > 0.0 {
            let target = u * sum_w;
            let mut acc = 0.0;
            for (idx, &w) in weights.iter().enumerate() {
                acc += w;
                if target <= acc {
                    chosen_idx = idx;
                    break;
                }
            }
        }
        let chosen = &input.legal_actions[chosen_idx];
        let mut probs = BTreeMap::new();
        for (idx, action) in input.legal_actions.iter().enumerate() {
            probs.insert(action.id.clone(), if sum_w > 0.0 { weights[idx] / sum_w } else { 0.0 });
        }
        Ok(DecisionOutput {
            action_id: chosen.id.clone(),
            confidence: probs.get(&chosen.id).copied(),
            probabilities: Some(probs),
            rationale: None,
            source: DecisionSource::Code {
                provider_id: self.provider_id.clone(),
            },
        })
    }
}

/// Recorded decision entry stored in the match's Decision Tape for deterministic replay & audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub tick: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub side: TeamSide,
    pub kind: DecisionKind,
    pub actor_roster_idx: Option<u8>,
    pub action_id: String,
    pub action_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<BTreeMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub source: DecisionSource,
}

/// Per-match router assigning unified `DecisionProvider`s by team side and optional `DecisionKind`.
#[derive(Clone)]
pub struct DecisionRouter {
    default_provider: Arc<dyn DecisionProvider>,
    side_providers: BTreeMap<TeamSide, Arc<dyn DecisionProvider>>,
    scoped_providers: BTreeMap<(TeamSide, DecisionKind), Arc<dyn DecisionProvider>>,
    record_tape: bool,
    max_tape_records: usize,
}

impl Default for DecisionRouter {
    fn default() -> Self {
        Self {
            default_provider: Arc::new(CodeDecisionProvider::default()),
            side_providers: BTreeMap::new(),
            scoped_providers: BTreeMap::new(),
            record_tape: true,
            max_tape_records: 4096,
        }
    }
}

impl DecisionRouter {
    pub fn with_default(provider: Arc<dyn DecisionProvider>) -> Self {
        Self {
            default_provider: provider,
            ..Self::default()
        }
    }

    pub fn set_side_provider(&mut self, side: TeamSide, provider: Arc<dyn DecisionProvider>) {
        self.side_providers.insert(side, provider);
    }

    pub fn set_scoped_provider(
        &mut self,
        side: TeamSide,
        kind: DecisionKind,
        provider: Arc<dyn DecisionProvider>,
    ) {
        self.scoped_providers.insert((side, kind), provider);
    }

    pub fn has_custom_provider(&self, side: TeamSide, kind: DecisionKind) -> bool {
        self.scoped_providers.contains_key(&(side, kind)) || self.side_providers.contains_key(&side)
    }

    pub fn provider_for(&self, side: TeamSide, kind: DecisionKind) -> &dyn DecisionProvider {
        if let Some(p) = self.scoped_providers.get(&(side, kind)) {
            return p.as_ref();
        }
        if let Some(p) = self.side_providers.get(&side) {
            return p.as_ref();
        }
        self.default_provider.as_ref()
    }

    pub fn record_tape(&self) -> bool {
        self.record_tape
    }

    pub fn max_tape_records(&self) -> usize {
        self.max_tape_records
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input() -> DecisionInput {
        DecisionInput {
            kind: DecisionKind::OnBallDecision,
            instruction: "Choose the optimal on-ball action.".to_string(),
            observation: CourtObservation {
                tick: 120,
                quarter: 4,
                game_clock_ds: 100,
                shot_clock_ds: Some(80),
                home_score: 98,
                away_score: 100,
                side: TeamSide::Home,
                actor_roster_idx: Some(0),
                attack_direction: 1.0,
                ball_xyz_m: [6.5, 1.2, 1.1],
                active_play_id: Some("five_out_delay".to_string()),
                players: vec![],
                context: BTreeMap::new(),
            },
            legal_actions: vec![
                LegalAction {
                    id: "shoot".to_string(),
                    label: "Jump Shot".to_string(),
                    description: "Take a contested 3-point jumper".to_string(),
                    code_score: Some(0.92),
                },
                LegalAction {
                    id: "pass_slot_2".to_string(),
                    label: "Pass to Corner".to_string(),
                    description: "Kick out to wide-open corner shooter".to_string(),
                    code_score: Some(1.35),
                },
            ],
        }
    }

    #[test]
    fn code_provider_selects_highest_scored_action_and_sanitizes_for_models() {
        let input = sample_input();
        let sanitized = input.sanitized_for_model();
        assert!(sanitized.legal_actions.iter().all(|a| a.code_score.is_none()));

        let provider = CodeDecisionProvider::default();
        let mut rng = || 0.5;
        let out = provider.decide(&input, &mut rng).expect("code decision");
        assert_eq!(out.action_id, "pass_slot_2");
        assert!(matches!(out.source, DecisionSource::Code { .. }));
    }
}
