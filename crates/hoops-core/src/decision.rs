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

pub use crate::execution_hooks::TeamSide;

/// Eight atomic basketball decision domains covering players, coaches, and officials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// Coach: offensive play / transition call at possession start.
    PlayCall,
    /// Coach: defensive coverage / matchup scheme adjustment.
    DefenseScheme,
    /// Coach: active lineup substitution / rotation decision.
    Substitution,
    /// Coach: timeout, coach's challenge, or intentional foul management.
    GameManagement,
    /// Player: ball-handler action (shoot, drive, pass, hold, use screen).
    OnBallDecision,
    /// Player: off-ball intent (space, cut, screen, roll/pop, crash/get back).
    OffBallDecision,
    /// Player: defensive intent (pressure, screen coverage, help/rotate, closeout, contest, box out).
    DefensiveDecision,
    /// Official: subjective gray-zone officiating call or challenge review.
    RefereeCall,
}

impl DecisionKind {
    pub const ALL: [Self; 8] = [
        Self::PlayCall,
        Self::DefenseScheme,
        Self::Substitution,
        Self::GameManagement,
        Self::OnBallDecision,
        Self::OffBallDecision,
        Self::DefensiveDecision,
        Self::RefereeCall,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlayCall => "play_call",
            Self::DefenseScheme => "defense_scheme",
            Self::Substitution => "substitution",
            Self::GameManagement => "game_management",
            Self::OnBallDecision => "on_ball_decision",
            Self::OffBallDecision => "off_ball_decision",
            Self::DefensiveDecision => "defensive_decision",
            Self::RefereeCall => "referee_call",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        if name == "defensive_reaction" {
            return Some(Self::DefensiveDecision);
        }
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }
}

/// Active role context used solely to compute a player's per-situation engagement offset
/// inside their own fixed physiological `[t_min_ticks, t_max_ticks]` cognitive bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionRoleContext {
    OnBall,
    OffBall,
    Defense,
}

/// Individual physiological/cognitive reaction envelope (fixed per player for the match,
/// independent of fatigue, pressure, or current on-court role).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CognitiveBounds {
    /// Fastest possible reaction/re-evaluation cadence in ticks (0.1s/tick).
    pub t_min_ticks: u8,
    /// Slowest possible reaction/re-evaluation cadence in ticks (0.1s/tick).
    pub t_max_ticks: u8,
    /// Natural baseline cadence inside `[t_min_ticks, t_max_ticks]`.
    pub base_ticks: u8,
}

impl Default for CognitiveBounds {
    fn default() -> Self {
        Self {
            t_min_ticks: 3,
            t_max_ticks: 9,
            base_ticks: 6,
        }
    }
}

impl CognitiveBounds {
    /// Derive a player's fixed `[t_min_ticks, t_max_ticks]` envelope from their 38 attributes.
    /// Uses general processing/reaction attributes only (independent of state or role).
    pub fn from_attributes(attrs: &[u8; 38]) -> Self {
        use hoops_spec::AttrIdx;
        let norm = |idx: AttrIdx| (f64::from(attrs[idx as usize]).clamp(25.0, 99.0) - 25.0) / 74.0;
        let baseline_iq = (norm(AttrIdx::PassVision)
            + norm(AttrIdx::ShotSelectionIq)
            + norm(AttrIdx::OffBallMovement)
            + norm(AttrIdx::HelpDefenseIq)
            + norm(AttrIdx::ComposureClutch))
            / 5.0;
        let t_min = (5.0 - 3.0 * baseline_iq).round().clamp(2.0, 5.0) as u8;
        let t_max = (12.0 - 5.0 * baseline_iq).round().clamp(7.0, 12.0) as u8;
        let t_max = t_max.max(t_min + 2);
        let base = ((u16::from(t_min) + u16::from(t_max)) / 2) as u8;
        Self {
            t_min_ticks: t_min,
            t_max_ticks: t_max,
            base_ticks: base,
        }
    }
}

/// L3 off-ball offensive intent committed by one of the four off-ball attackers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case")]
pub enum OffBallIntent {
    SpaceToCorner { left: bool },
    SpaceToWing { left: bool },
    SpaceToDunker { left: bool },
    CutToRim,
    BackdoorCut,
    SetBallScreen,
    SetOffBallScreen { target_slot: u8 },
    RollToRim,
    ShortRoll,
    PopToPerimeter,
    CrashOffensiveGlass,
    TransitionGetBack,
}

/// L3 defensive intent committed by one of the five defenders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case")]
pub enum DefensiveIntent {
    TightPressure,
    SagContain,
    FightOverScreen,
    GoUnderScreen,
    CallSwitch { partner_slot: u8 },
    HedgeAndRecover,
    BlitzTrap,
    ContestJump,
    StayDown,
    DenyPass,
    StayHome,
    StuntAndRecover,
    HelpRotate { target_slot: u8 },
    Closeout { target_slot: u8 },
    BoxOut { target_slot: u8 },
    ChaseRebound,
}

/// Unified L3 player intent stored on `PlayerDecisionClock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlayerIntent {
    #[default]
    None,
    OffBall(OffBallIntent),
    Defense(DefensiveIntent),
}

/// Per-player asynchronous decision clock & intent commitment state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerDecisionClock {
    pub bounds: CognitiveBounds,
    pub next_eval_tick: u32,
    pub pending_event_tick: Option<u32>,
    pub active_intent: PlayerIntent,
    pub commit_until_tick: u32,
    pub last_cadence_ticks: u8,
}

impl Default for PlayerDecisionClock {
    fn default() -> Self {
        let bounds = CognitiveBounds::default();
        Self {
            bounds,
            next_eval_tick: 0,
            pending_event_tick: None,
            active_intent: PlayerIntent::None,
            commit_until_tick: 0,
            last_cadence_ticks: bounds.base_ticks,
        }
    }
}

impl PlayerDecisionClock {
    pub fn new(bounds: CognitiveBounds) -> Self {
        Self {
            bounds,
            next_eval_tick: 0,
            pending_event_tick: None,
            active_intent: PlayerIntent::None,
            commit_until_tick: 0,
            last_cadence_ticks: bounds.base_ticks,
        }
    }

    /// Compute the effective cadence in ticks as:
    /// `clamp(base_ticks + delta_role + delta_state + delta_jitter, t_min_ticks, t_max_ticks)`.
    /// `t_min_ticks` and `t_max_ticks` remain pure individual physiological bounds.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_cadence(
        &self,
        attrs: &[u8; 38],
        role: DecisionRoleContext,
        cumulative_stamina: f64,
        burst_energy: f64,
        contact_recovery_ticks: u8,
        clutch_active: bool,
        jitter_sample: f64,
    ) -> u8 {
        use hoops_spec::AttrIdx;
        let norm = |idx: AttrIdx| (f64::from(attrs[idx as usize]).clamp(25.0, 99.0) - 25.0) / 74.0;

        // Role engagement affinity in [0.0, 1.0]: centered at 0.5 -> delta_role in [-2.0, +2.0]
        let engagement = match role {
            DecisionRoleContext::OnBall => {
                0.45 * norm(AttrIdx::PassVision)
                    + 0.35 * norm(AttrIdx::ShotSelectionIq)
                    + 0.20 * norm(AttrIdx::BallHandle)
            }
            DecisionRoleContext::OffBall => {
                0.50 * norm(AttrIdx::OffBallMovement)
                    + 0.25 * norm(AttrIdx::PassVision)
                    + 0.25 * norm(AttrIdx::Hustle)
            }
            DecisionRoleContext::Defense => {
                let def_skill = norm(AttrIdx::PerimeterDefense).max(norm(AttrIdx::InteriorDefense));
                0.40 * norm(AttrIdx::HelpDefenseIq)
                    + 0.35 * norm(AttrIdx::Hustle)
                    + 0.25 * def_skill
            }
        };
        let delta_role = (0.5 - engagement) * 4.0;

        // Real-time physiological & psychological state offset (independent of bounds definition)
        let stamina_frac = if cumulative_stamina > 1.5 {
            (cumulative_stamina / 100.0).clamp(0.0, 1.0)
        } else {
            cumulative_stamina.clamp(0.0, 1.0)
        };
        let burst_frac = if burst_energy > 1.5 {
            (burst_energy / 100.0).clamp(0.0, 1.0)
        } else {
            burst_energy.clamp(0.0, 1.0)
        };
        let fatigue_penalty = (1.0 - (0.7 * stamina_frac + 0.3 * burst_frac)) * 2.5;
        let balance_penalty = if contact_recovery_ticks > 0 { 1.0 } else { 0.0 };
        let clutch_delta = if clutch_active {
            (0.5 - norm(AttrIdx::ComposureClutch)) * 2.0
        } else {
            0.0
        };
        let delta_state = fatigue_penalty + balance_penalty + clutch_delta;

        // Deterministic micro-jitter in {-1, 0, +1}
        let delta_jitter = if jitter_sample < 0.25 {
            -1.0
        } else if jitter_sample > 0.75 {
            1.0
        } else {
            0.0
        };

        let raw = f64::from(self.bounds.base_ticks) + delta_role + delta_state + delta_jitter;
        raw.round().clamp(
            f64::from(self.bounds.t_min_ticks),
            f64::from(self.bounds.t_max_ticks),
        ) as u8
    }

    /// Schedule an event-driven wake-up; strictly bounded below by `t_min_ticks`.
    pub fn schedule_event_wake(
        &mut self,
        sim_tick: u32,
        cadence_ticks: u8,
        interrupt_commit: bool,
    ) {
        let half = ((f64::from(cadence_ticks) * 0.5).round() as u8)
            .max(self.bounds.t_min_ticks)
            .min(self.bounds.t_max_ticks);
        let wake = sim_tick.saturating_add(u32::from(half));
        self.pending_event_tick = Some(match self.pending_event_tick {
            Some(prev) => prev.min(wake),
            None => wake,
        });
        if interrupt_commit {
            self.commit_until_tick = self.commit_until_tick.min(wake);
        }
    }

    pub fn is_due(&self, sim_tick: u32) -> bool {
        if let Some(ev_tick) = self.pending_event_tick {
            if sim_tick >= ev_tick {
                return true;
            }
        }
        sim_tick >= self.next_eval_tick && sim_tick >= self.commit_until_tick
    }

    pub fn commit_intent(
        &mut self,
        sim_tick: u32,
        intent: PlayerIntent,
        cadence_ticks: u8,
        min_commit_ticks: u8,
    ) {
        let clamped = cadence_ticks.clamp(self.bounds.t_min_ticks, self.bounds.t_max_ticks);
        self.active_intent = intent;
        self.last_cadence_ticks = clamped;
        self.next_eval_tick = sim_tick.saturating_add(u32::from(clamped));
        self.commit_until_tick = sim_tick.saturating_add(u32::from(min_commit_ticks));
        if self.pending_event_tick.is_some_and(|t| sim_tick >= t) {
            self.pending_event_tick = None;
        }
    }
}

/// Officiating profile governing subjective gray-zone whistle strictness & reaction lag.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RefereeProfile {
    /// 0.0 = playoff physical / lenient, 1.0 = tight regular-season whistle.
    pub strictness: f32,
    /// Reaction delay in ticks (1..=3) between gray-zone contact and whistle.
    pub whistle_reaction_ticks: u8,
}

impl Default for RefereeProfile {
    fn default() -> Self {
        Self {
            strictness: 0.55,
            whistle_reaction_ticks: 2,
        }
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

    /// Batch decision entrypoint for same-tick actors sharing an identical observation snapshot.
    /// External adapters (e.g. `ModelDecisionProvider`) may override this to dispatch concurrently.
    fn decide_batch(
        &self,
        inputs: &[DecisionInput],
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Vec<Result<DecisionOutput, DecisionProviderError>> {
        inputs
            .iter()
            .map(|input| self.decide(input, rng_sample))
            .collect()
    }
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
            probs.insert(
                action.id.clone(),
                if sum_w > 0.0 {
                    weights[idx] / sum_w
                } else {
                    0.0
                },
            );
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cadence_ticks: Option<u8>,
    pub source: DecisionSource,
}

/// Per-match router assigning unified `DecisionProvider`s by player, team+kind, official, or default.
#[derive(Clone)]
pub struct DecisionRouter {
    default_provider: Arc<dyn DecisionProvider>,
    side_providers: BTreeMap<TeamSide, Arc<dyn DecisionProvider>>,
    scoped_providers: BTreeMap<(TeamSide, DecisionKind), Arc<dyn DecisionProvider>>,
    player_providers: BTreeMap<(TeamSide, u8, DecisionKind), Arc<dyn DecisionProvider>>,
    referee_provider: Option<Arc<dyn DecisionProvider>>,
    record_tape: bool,
    max_tape_records: usize,
}

impl Default for DecisionRouter {
    fn default() -> Self {
        Self {
            default_provider: Arc::new(CodeDecisionProvider::default()),
            side_providers: BTreeMap::new(),
            scoped_providers: BTreeMap::new(),
            player_providers: BTreeMap::new(),
            referee_provider: None,
            record_tape: false,
            max_tape_records: 8192,
        }
    }
}

impl DecisionRouter {
    pub fn with_default(provider: Arc<dyn DecisionProvider>) -> Self {
        Self {
            default_provider: provider,
            record_tape: true,
            ..Self::default()
        }
    }

    pub fn set_side_provider(&mut self, side: TeamSide, provider: Arc<dyn DecisionProvider>) {
        self.side_providers.insert(side, provider);
        self.record_tape = true;
    }

    pub fn set_scoped_provider(
        &mut self,
        side: TeamSide,
        kind: DecisionKind,
        provider: Arc<dyn DecisionProvider>,
    ) {
        if kind == DecisionKind::RefereeCall {
            self.referee_provider = Some(provider);
        } else {
            self.scoped_providers.insert((side, kind), provider);
        }
        self.record_tape = true;
    }

    pub fn set_player_provider(
        &mut self,
        side: TeamSide,
        roster_idx: u8,
        kind: DecisionKind,
        provider: Arc<dyn DecisionProvider>,
    ) {
        self.player_providers
            .insert((side, roster_idx, kind), provider);
        self.record_tape = true;
    }

    pub fn set_referee_provider(&mut self, provider: Arc<dyn DecisionProvider>) {
        self.referee_provider = Some(provider);
        self.record_tape = true;
    }

    pub fn has_custom_referee_provider(&self) -> bool {
        self.referee_provider.is_some()
    }

    pub fn referee_provider(&self) -> &dyn DecisionProvider {
        self.referee_provider
            .as_deref()
            .unwrap_or_else(|| self.default_provider.as_ref())
    }

    pub fn has_custom_provider(&self, side: TeamSide, kind: DecisionKind) -> bool {
        if kind == DecisionKind::RefereeCall {
            return self.referee_provider.is_some();
        }
        self.scoped_providers.contains_key(&(side, kind))
            || self.side_providers.contains_key(&side)
            || self
                .player_providers
                .keys()
                .any(|(s, _, k)| *s == side && *k == kind)
    }

    pub fn has_custom_provider_for_actor(
        &self,
        side: TeamSide,
        actor_roster_idx: Option<u8>,
        kind: DecisionKind,
    ) -> bool {
        if kind == DecisionKind::RefereeCall {
            return self.referee_provider.is_some();
        }
        if let Some(r) = actor_roster_idx {
            if self.player_providers.contains_key(&(side, r, kind)) {
                return true;
            }
        }
        self.scoped_providers.contains_key(&(side, kind)) || self.side_providers.contains_key(&side)
    }

    pub fn should_invoke(&self, side: TeamSide, kind: DecisionKind) -> bool {
        self.record_tape || self.has_custom_provider(side, kind)
    }

    pub fn should_invoke_for_actor(
        &self,
        side: TeamSide,
        actor_roster_idx: Option<u8>,
        kind: DecisionKind,
    ) -> bool {
        self.record_tape || self.has_custom_provider_for_actor(side, actor_roster_idx, kind)
    }

    pub fn provider_for(&self, side: TeamSide, kind: DecisionKind) -> &dyn DecisionProvider {
        self.provider_for_actor(side, None, kind)
    }

    pub fn provider_for_actor(
        &self,
        side: TeamSide,
        actor_roster_idx: Option<u8>,
        kind: DecisionKind,
    ) -> &dyn DecisionProvider {
        if kind == DecisionKind::RefereeCall {
            return self.referee_provider();
        }
        if let Some(r) = actor_roster_idx {
            if let Some(p) = self.player_providers.get(&(side, r, kind)) {
                return p.as_ref();
            }
        }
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

    pub fn set_record_tape(&mut self, record_tape: bool) {
        self.record_tape = record_tape;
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
        assert!(sanitized
            .legal_actions
            .iter()
            .all(|a| a.code_score.is_none()));

        let provider = CodeDecisionProvider::default();
        let mut rng = || 0.5;
        let out = provider.decide(&input, &mut rng).expect("code decision");
        assert_eq!(out.action_id, "pass_slot_2");
        assert!(matches!(out.source, DecisionSource::Code { .. }));
    }

    #[test]
    fn cognitive_bounds_respect_hard_envelope_and_differentiate_engagement() {
        use hoops_spec::AttrIdx;
        let mut def_specialist = [65u8; 38];
        def_specialist[AttrIdx::HelpDefenseIq as usize] = 95;
        def_specialist[AttrIdx::Hustle as usize] = 95;
        def_specialist[AttrIdx::PerimeterDefense as usize] = 92;
        def_specialist[AttrIdx::OffBallMovement as usize] = 45;
        def_specialist[AttrIdx::PassVision as usize] = 45;

        let bounds = CognitiveBounds::from_attributes(&def_specialist);
        assert!(bounds.t_min_ticks <= bounds.base_ticks && bounds.base_ticks <= bounds.t_max_ticks);
        let mut clock = PlayerDecisionClock::new(bounds);

        // Fresh state: defense should be strictly faster than off-ball within the SAME fixed bounds
        let def_fresh = clock.compute_cadence(
            &def_specialist,
            DecisionRoleContext::Defense,
            1.0,
            1.0,
            0,
            false,
            0.5,
        );
        let off_fresh = clock.compute_cadence(
            &def_specialist,
            DecisionRoleContext::OffBall,
            1.0,
            1.0,
            0,
            false,
            0.5,
        );
        assert!(
            def_fresh < off_fresh,
            "expected def ({def_fresh}) < off ({off_fresh})"
        );
        assert!(def_fresh >= bounds.t_min_ticks && off_fresh <= bounds.t_max_ticks);

        // Extreme fatigue + contact recovery + jitter must NEVER exceed t_max_ticks
        let exhausted = clock.compute_cadence(
            &def_specialist,
            DecisionRoleContext::OffBall,
            0.0,
            0.0,
            5,
            true,
            0.99,
        );
        assert!(exhausted <= bounds.t_max_ticks && exhausted >= bounds.t_min_ticks);

        // Event wake must NEVER be faster than t_min_ticks
        clock.schedule_event_wake(100, bounds.t_min_ticks, true);
        let wake = clock.pending_event_tick.unwrap();
        assert!(wake >= 100 + u32::from(bounds.t_min_ticks));
    }

    #[test]
    fn router_supports_player_and_referee_granularity() {
        let mut router = DecisionRouter::default();
        let team_p = Arc::new(CodeDecisionProvider::new("team_p", 0.0, true));
        let star_p = Arc::new(CodeDecisionProvider::new("star_p", 0.0, true));
        let ref_p = Arc::new(CodeDecisionProvider::new("ref_p", 0.0, true));

        router.set_scoped_provider(TeamSide::Home, DecisionKind::OffBallDecision, team_p);
        router.set_player_provider(TeamSide::Home, 0, DecisionKind::OffBallDecision, star_p);
        router.set_referee_provider(ref_p);

        assert_eq!(
            router
                .provider_for_actor(TeamSide::Home, Some(0), DecisionKind::OffBallDecision)
                .id(),
            "star_p"
        );
        assert_eq!(
            router
                .provider_for_actor(TeamSide::Home, Some(1), DecisionKind::OffBallDecision)
                .id(),
            "team_p"
        );
        assert_eq!(
            router
                .provider_for_actor(TeamSide::Home, None, DecisionKind::RefereeCall)
                .id(),
            "ref_p"
        );
        assert!(router.has_custom_referee_provider());
    }

    #[test]
    fn should_invoke_unifies_record_tape_and_custom_provider_gates() {
        let mut router = DecisionRouter::default();
        assert!(!router.record_tape());
        assert!(!router.has_custom_provider(TeamSide::Home, DecisionKind::PlayCall));
        assert!(!router.should_invoke(TeamSide::Home, DecisionKind::PlayCall));
        assert!(!router.should_invoke_for_actor(
            TeamSide::Home,
            Some(0),
            DecisionKind::OnBallDecision
        ));

        router.set_record_tape(true);
        assert!(router.record_tape());
        assert!(router.should_invoke(TeamSide::Home, DecisionKind::PlayCall));
        assert!(router.should_invoke_for_actor(
            TeamSide::Home,
            Some(0),
            DecisionKind::OnBallDecision
        ));

        let custom = Arc::new(CodeDecisionProvider::new("custom_p", 0.0, true));
        router.set_player_provider(TeamSide::Home, 0, DecisionKind::OnBallDecision, custom);
        assert!(router.record_tape());
        router.set_record_tape(false);
        assert!(router.should_invoke(TeamSide::Home, DecisionKind::OnBallDecision));
        assert!(router.should_invoke_for_actor(
            TeamSide::Home,
            Some(0),
            DecisionKind::OnBallDecision
        ));
        assert!(!router.should_invoke_for_actor(
            TeamSide::Home,
            Some(1),
            DecisionKind::OnBallDecision
        ));
    }
}
