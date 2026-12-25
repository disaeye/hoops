//! Read-only 5-stage decision diagnostic probe (`perception -> opportunity -> decision -> intent -> execution`).
//!
//! Off by default (`Option<DecisionDiagnosticProbe>` on `SimulationEngine`).
//! Strictly read-only: never consumes RNG, never mutates `GameState` or `EngineIntentState`,
//! and leaves `rolling_hash` bit-for-bit identical whether enabled or disabled.

use serde::{Deserialize, Serialize};

use crate::tactics::CandidateAction;

/// Default hard cap on captured diagnostic records to prevent unbounded memory growth.
pub const DEFAULT_MAX_DIAGNOSTIC_RECORDS: usize = 4096;

/// Configuration for the optional read-only 5-stage decision diagnostic probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionDiagnosticConfig {
    /// Inclusive starting simulation tick to capture.
    pub from_tick: u32,
    /// Inclusive ending simulation tick to capture.
    pub to_tick: u32,
    /// Optional roster index filter (`0..30`). When `None`, captures all matching players.
    pub player_roster_idx: Option<u8>,
    /// Maximum number of top-scored candidates to retain in the opportunity stage.
    pub max_candidates: usize,
}

impl Default for DecisionDiagnosticConfig {
    fn default() -> Self {
        Self {
            from_tick: 0,
            to_tick: u32::MAX,
            player_roster_idx: None,
            max_candidates: 5,
        }
    }
}

impl DecisionDiagnosticConfig {
    #[inline]
    pub fn matches(&self, tick: u32, roster_idx: u8) -> bool {
        tick >= self.from_tick
            && tick <= self.to_tick
            && self.player_roster_idx.is_none_or(|r| r == roster_idx)
    }
}

/// Stage 1: What the player perceived on this tick (Wave A–C grounded telemetry).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticPerceptionStage {
    pub ball_holder_roster_idx: u8,
    pub ball_holder_slot: u8,
    pub ball_pos_m: [f64; 2],
    #[serde(default)]
    pub player_pos_m: [f64; 2],
    pub handler_speed_m_s: f64,
    pub handler_yaw_rad: f64,
    pub dist_to_rim_m: f64,
    pub nearest_def_roster_idx: u8,
    pub nearest_def_dist_m: f64,
    pub second_def_dist_m: f64,
    pub shot_clock_ds: Option<u16>,
    pub game_clock_ds: u16,
    pub quarter: u8,
    pub in_backcourt_phase: bool,
    pub pre_catch_scanned: bool,
    pub drive_delta_t_ms: i16,
    pub contest_at_release_cm: u16,
    pub shot_window_clear: bool,
    pub defender_closeout_overshoot: bool,
    pub observed_pnr_coverage: String,
    #[serde(default)]
    pub planned_pnr_coverage: String,
    #[serde(default)]
    pub resolved_pnr_coverage: Option<String>,
    pub pnr_screen_angle_quality: f64,
    pub pnr_roller_advantage_cm: i16,
    pub help_pull_count: u8,
    pub advantage_pass_target_open_cm: u16,
    pub extra_pass_window: bool,
    pub team_identity_profile: String,
    pub clutch_hierarchy_active: bool,
    // --- Wave A–C grounded perception & situation fields ---
    /// Directional rim-protection corridor defenders between player and rim.
    #[serde(default)]
    pub rim_corridor_protectors: u8,
    /// Reachable paint rim protectors near the basket.
    #[serde(default)]
    pub paint_rim_protectors: u8,
    /// Distance (m) from the rim to the closest rim protector, if any.
    #[serde(default)]
    pub nearest_rim_protector_dist_m: Option<f64>,
    /// Decentralized defensive shell role (`OnBall`/`StrongSideDeny`/`NailHelper`/`LowMan`/`WeakSidePerimeter`) for defenders.
    #[serde(default)]
    pub shell_role: Option<String>,
    /// Team offensive concept prior (`FiveOutMotion`/`HighPnrSpread`/`HornsAction`/`FourOutOneIn`).
    #[serde(default)]
    pub play_concept: String,
    /// Angular hip-lag mismatch (rad) of the nearest defender (or self when defending).
    #[serde(default)]
    pub defender_hip_lag_rad: f64,
    /// Openness (m) to nearest opponent (offense) or distance to assigned matchup (defense).
    #[serde(default)]
    pub openness_m: f64,
    /// Local observable advantage metrics $V(s)$ from `AdvantageState::compute`.
    #[serde(default)]
    pub on_ball_advantage: f32,
    #[serde(default)]
    pub rim_protection_index: f32,
    #[serde(default)]
    pub help_rotation_gap: f32,
    #[serde(default)]
    pub clock_urgency: f32,
    #[serde(default)]
    pub def_set_index: f32,
}

/// One scored candidate action in Stage 2/3.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticCandidateScore {
    pub action: String,
    pub score: f64,
    #[serde(default)]
    pub expected_value: f32,
    #[serde(default)]
    pub spacing_value: f32,
    #[serde(default)]
    pub coach_alignment: f32,
    #[serde(default)]
    pub risk_cost: f32,
    #[serde(default)]
    pub target_slot: Option<u8>,
    #[serde(default)]
    pub target_xy: Option<[f64; 2]>,
}

/// Stage 2: Legal candidate actions and top evaluated scores.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticOpportunityStage {
    pub mode: String,
    pub legal_count: usize,
    pub top_candidates: Vec<DiagnosticCandidateScore>,
}

/// Stage 3: Decision gate, cooldown/cadence window, and chosen action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticDecisionStage {
    pub chosen_action: Option<String>,
    pub window_state: String,
    pub source: String,
    pub feet_set_ticks: u16,
    pub cadence_ticks: u8,
    pub next_eval_tick: u32,
    #[serde(default)]
    pub cooldown_remaining_ticks: u32,
    #[serde(default)]
    pub active_intent: String,
    #[serde(default)]
    pub commit_ticks: u16,
    #[serde(default)]
    pub elapsed_ticks: u16,
}

/// Stage 4: Active play/action intent and transition context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticIntentStage {
    pub active_play_id: String,
    pub play_phase_idx: u8,
    pub play_status: String,
    pub action_state: String,
    pub action_timer_ds: u16,
    pub hold_active: bool,
    pub follow_play_active: bool,
    pub switch_iso_active: bool,
    pub transition_reason: String,
    pub intent_interrupt_reason: Option<String>,
    pub pump_fake_active: bool,
}

/// Stage 5: Final applied action or execution veto reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticExecutionStage {
    pub applied_action: Option<String>,
    pub veto_reason: Option<String>,
}

/// One complete 5-stage decision diagnostic record for a single tick and court slot (0..10).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionDiagnosticRecord {
    pub tick: u32,
    pub possession_id: u32,
    pub team_side: u8,
    #[serde(default)]
    pub player_slot: u8,
    pub player_roster_idx: u8,
    pub player_name: String,
    #[serde(default)]
    pub role: String,
    pub perception: DiagnosticPerceptionStage,
    pub opportunity: DiagnosticOpportunityStage,
    pub decision: DiagnosticDecisionStage,
    pub intent: DiagnosticIntentStage,
    pub execution: DiagnosticExecutionStage,
}

/// Runtime container held optionally by `SimulationEngine`.
#[derive(Debug, Clone)]
pub struct DecisionDiagnosticProbe {
    pub config: DecisionDiagnosticConfig,
    /// Optional court slot filter (`0..10`, where `0..5`=Home, `5..10`=Away). `None` captures all 10 slots.
    pub slot_filter: Option<u8>,
    /// Hard cap on stored records to prevent unbounded memory growth.
    pub max_records: usize,
    /// True if one or more matching records were dropped due to `max_records`.
    pub truncated: bool,
    pub records: Vec<DecisionDiagnosticRecord>,
}

impl Default for DecisionDiagnosticProbe {
    fn default() -> Self {
        Self {
            config: DecisionDiagnosticConfig::default(),
            slot_filter: None,
            max_records: DEFAULT_MAX_DIAGNOSTIC_RECORDS,
            truncated: false,
            records: Vec::new(),
        }
    }
}

impl DecisionDiagnosticProbe {
    pub fn new(config: DecisionDiagnosticConfig) -> Self {
        Self {
            config,
            slot_filter: None,
            max_records: DEFAULT_MAX_DIAGNOSTIC_RECORDS,
            truncated: false,
            records: Vec::new(),
        }
    }

    pub fn new_with_filter(
        config: DecisionDiagnosticConfig,
        slot_filter: Option<u8>,
        max_records: usize,
    ) -> Self {
        Self {
            config,
            slot_filter,
            max_records: max_records.max(1),
            truncated: false,
            records: Vec::new(),
        }
    }

    #[inline]
    pub fn matches_slot(&self, tick: u32, slot: u8, roster_idx: u8) -> bool {
        self.records.len() < self.max_records
            && self.config.matches(tick, roster_idx)
            && self.slot_filter.is_none_or(|s| s == slot)
    }

    #[inline]
    pub fn try_match_slot(&mut self, tick: u32, slot: u8, roster_idx: u8) -> bool {
        if !self.config.matches(tick, roster_idx) || !self.slot_filter.is_none_or(|s| s == slot) {
            return false;
        }
        if self.records.len() >= self.max_records {
            self.truncated = true;
            return false;
        }
        true
    }

    pub fn push(&mut self, record: DecisionDiagnosticRecord) {
        if self.records.len() < self.max_records {
            self.records.push(record);
        } else {
            self.truncated = true;
        }
    }

    /// Backfills Stage 5 execution outcome for the matching `(tick, slot)` record from the current tick.
    pub fn update_execution(
        &mut self,
        tick: u32,
        slot: u8,
        applied_action: Option<String>,
        veto_reason: Option<String>,
    ) {
        for rec in self.records.iter_mut().rev() {
            if rec.tick < tick {
                break;
            }
            if rec.tick == tick && rec.player_slot == slot {
                rec.execution.applied_action = applied_action;
                rec.execution.veto_reason = veto_reason;
                break;
            }
        }
    }
}

/// Formats a [`CandidateAction`] into a concise human-readable label.
#[allow(dead_code)]
pub fn format_candidate_action(action: CandidateAction) -> String {
    match action {
        CandidateAction::Shoot => "Shoot".to_owned(),
        CandidateAction::Drive { corridor } => format!("Drive(c{corridor})"),
        CandidateAction::Pass { target_slot, .. } => format!("Pass(slot={target_slot})"),
        CandidateAction::Pivot { dir_idx } => format!("Pivot(d{dir_idx})"),
        CandidateAction::PumpFake => "PumpFake".to_owned(),
        CandidateAction::Hold => "Hold".to_owned(),
        CandidateAction::FollowPlay => "FollowPlay".to_owned(),
    }
}

/// Extracts up to `limit` highest-scoring candidates in descending score order.
#[allow(dead_code)]
pub fn top_candidate_scores(
    scored: &[(CandidateAction, f64)],
    limit: usize,
) -> Vec<DiagnosticCandidateScore> {
    if limit == 0 || scored.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<(CandidateAction, f64)> = scored.to_vec();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    sorted
        .into_iter()
        .take(limit)
        .map(|(action, score)| DiagnosticCandidateScore {
            action: format_candidate_action(action),
            score,
            expected_value: 0.0,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.0,
            target_slot: None,
            target_xy: None,
        })
        .collect()
}
