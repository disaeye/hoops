use crate::canonical_le_bytes::quantize_mm;
#[cfg(test)]
use crate::canonical_le_bytes::CanonicalLeBytes;
use crate::decision;
use crate::execution_hooks::{self, MatchPolicies, PolicyRejection};
use crate::intent_state::EngineIntentState;
use crate::model::{
    AuditGroundTruthRecord, BoundedTickEventBuf, DebugOverlayFrameV1, PublicFrameV1, SimSink,
};
#[cfg(test)]
use crate::model::{EngineCheckpointSnapshotV2, NullSimSink};
use crate::physics::{CcdDebugHooks, ContactPairs, CourtGeometry};
use crate::rng::RngBudgetExceeded;
use crate::rules::advance_clocks_sub_ds;
#[cfg(test)]
use crate::rules::set_clocks_exact_ds;
use crate::{
    commands::*, config_ir::*, enums::*, events::*, state::*, tactical_ir::*, tunables::*,
};
use thiserror::Error;
// --- 四层架构显式物理分目录（L4 -> L3 -> L2 -> L1） ---
mod l1_physics;
pub use l1_physics::physics::ShotReboundMotorPlan;
mod l2_rules;
pub mod l3_cognition;
pub mod l4_coach;
pub use l4_coach::{ato_window_is_open, select_pass_kind, ATO_SELECTION_MAX_SHOT_CLOCK_DS};
mod probes;

// 运行时基础设施（不归属单一决策层）
mod batch_driver;
mod checkpoint;
mod frames;
mod init;
mod policy_control;
pub(crate) mod slice_runner;
mod stage8;

// 公开与引擎内模块路径桥接
#[cfg(any(test, feature = "baseline-probe"))]
pub use probes::baseline_probe;

pub use crate::intent_state::SwitchIsoState;
pub use batch_driver::step_with_batch_ai;
pub use checkpoint::{SliceCheckpointError, SliceCheckpointV3};
pub use ingress::{AcceptedSliceInput, SliceIngress, SliceIngressError, SliceInput};
use l1_physics::kinematics::{CcdBuildContext, KinematicPlanContext, KinematicScreenContext};
use l1_physics::{physics, screens, shot_forms};
use l2_rules::{ingress, referee_decision};
pub use l3_cognition::{
    ActiveIntent, BallBelief, BeliefSlot, GameMemory, IntentKind, MotorCommand, PlayerHarness,
    PublicCue, SpeedMode, WorldBelief,
};
pub use l4_coach::coach_intent::{
    ActionEfficiencyLedger, CoachIntent, DefensePlaybooks, DefensiveRole, OffensiveRole,
};
pub use policy_control::{PendingPolicySwitchSnapshot, PolicyControlSnapshot};
pub use probes::decision_diagnostic_probe::{
    DecisionDiagnosticConfig, DecisionDiagnosticProbe, DecisionDiagnosticRecord,
    DiagnosticCandidateScore, DiagnosticDecisionStage, DiagnosticExecutionStage,
    DiagnosticIntentStage, DiagnosticOpportunityStage, DiagnosticPerceptionStage,
};
pub use screens::ScreenObservation;

pub(in crate::engine) use l2_rules::contact_rules::{
    advance_fiba_closely_guarded_timer, attacker_path_direct_to_rim, charge_contact_candidate,
    charge_contact_is_legal, defender_is_vertical_shot_contest, dribble_carry_violation,
    fiba_active_legal_guarding_position, fiba_closely_guarded, fiba_ncsc_suppresses_charge,
    is_legal_guarding_position, nba_restricted_area_forbids_charge,
    player_has_foot_in_restricted_area, shooting_motion_foul_probability,
    tracks_held_ball_footfalls, ChargeAttacker, ChargeDefender,
};

pub const MAX_SIM_TICKS: u32 = 200_000;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EngineInitError {
    #[error("MatchInitSpecV2 size {bytes} exceeds 256 KiB ({limit})")]
    InitSpecTooLarge { bytes: usize, limit: usize },
    #[error("invalid team roster count for team {side}")]
    InvalidRosterCount { side: u8 },
    #[error("invalid court rules: {0}")]
    InvalidCourtRules(&'static str),
    #[error("physics parameter arrays outside safe ranges")]
    InvalidPhysicsTunables,
    #[error("unsupported match initialization schema: {0}")]
    InvalidInitSchema(u16),
    #[error("invalid defense gameplan")]
    InvalidDefenseGameplan,
    #[error("invalid tactical catalog")]
    InvalidTacticalCatalog,
    #[error("invalid shot kinematics config: {0}")]
    InvalidShotKinematics(#[from] ShotKinematicsConfigError),
    #[error("invalid checkpoint state")]
    InvalidCheckpoint,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ReplayCommandError {
    #[error("expected ingress_seq {expected}, got {got}")]
    IngressSeqMismatch { expected: u64, got: u64 },
    #[error("command quota exceeded")]
    QuotaExceeded,
    #[error("command rejected during replay: {0:?}")]
    Rejected(CommandRejectReason),
}

/// One off-ball screen: the screener slot, the cutter slot it screens for, and
/// the screener's public court position at the moment the screen was detected.
#[derive(Debug, Clone, Copy)]
pub struct OffBallScreen {
    pub screener_pos: usize,
    pub cutter_pos: usize,
    pub screener_xy: (f64, f64),
}

/// Maximum number of off-ball screens that can be active on the same tick.
/// Together with the single on-ball screen this caps concurrent screens at four.
pub(super) const MAX_CONCURRENT_OFFBALL_SCREENS: usize = 3;
/// L2 规则层活球转换时间窗口（7.0 秒 = 70 ds），用于 Clear Path 与 Transition Take Foul 判定。
pub(in crate::engine) const LIVE_TRANSITION_WINDOW_DS: u8 = 70;

/// Read-only snapshot of the live offense's public play state.
#[derive(Debug, Clone, Copy)]
pub struct OffenseInspection {
    /// Whether the active play owns a compiled V2 graph.
    pub has_graph: bool,
    /// The graph node the play currently occupies.
    pub node_id: u8,
    /// The on-ball screen: (screener position, handler position, screener xy).
    pub ball_screen: Option<(usize, usize, (f64, f64))>,
    /// The off-ball screens currently set.
    pub offball_screens: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    /// How many entries of `offball_screens` are populated.
    pub offball_screen_count: usize,
    /// The dynamic fast-break lane target of each lineup position.
    pub transition_lanes: [(f64, f64); 5],
}

/// Test hook that forces a referee-noise branch once, so the real path can be
/// exercised deterministically; it never alters the probability draws themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefereeOverride {
    InadvertentWhistle,
    Flopping,
    /// Skips only the probability of a real pre-release receiver bump; the
    /// contact and closing-speed conditions still have to hold.
    InboundBump,
    /// Force the call only after real contact by a moving screen setter.
    MovingScreen,
}

/// Probability per live ball tick of an inadvertent whistle (Rule 6 §V(a)(8)):
/// a rare official error, about 0.04 per NBA game.
pub const INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK: f64 = 2.0e-6;
/// Probability per uncalled contact tick that the contact is judged a flop
/// (Rule 10 §XVII / FIBA Art. 36.2.1): about 0.03 per game.
pub const FLOPPING_PROB_PER_UNCALLED_CONTACT: f64 = 3.0e-5;

// Preserve the established public path while state lives outside engine execution.
pub use crate::intent_state::HoldCommitment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) enum HoldCommitmentStatus {
    None,
    Active,
    Reevaluate,
}

pub struct SimulationEngine {
    pub state: GameState,
    init_spec_sha256: [u8; 32],
    policies: MatchPolicies,
    first_policy_rejection: Option<PolicyRejection>,
    /// Single home for every engine-side commitment (`DEC-075`): restored
    /// engines continue from exactly these values.
    pub intent: EngineIntentState,
    pending_policy_switches: Vec<(u64, execution_hooks::SwitchPolicyBinding)>,
    next_policy_switch_sequence: u64,
    policy_binding_audit: Vec<execution_hooks::PolicyBindingApplied>,
    policy_control_boundary: bool,
    policy_last_control_side: Option<CommandSide>,
    // Roles already used for this throw-in, independent of subsequent policy bindings.
    // 12 immutable config fields (not hashed into StateHash):
    pub seed: u64,
    pub philox_key: [u32; 2],
    pub canonical_team_ids: [u8; 2],
    pub intentional_foul_policy: IntentionalFoulPolicy,
    pub state_hash_mode: StateHashMode,
    pub config_hashes: ConfigHashes,
    pub ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub tactical_catalog: Option<CompiledTacticalCatalog>,
    pub defenses: DefensePlaybooks,
    pub shot_kinematics: Option<ShotKinematicsConfigV1>,
    pub badges: Vec<BadgeDef>,
    pub teams: [CompiledTeamSnapshot; 2],
    // Derived & transient per-tick buffers:
    pub geom: CourtGeometry,
    pub prev_rolling_hash: [u8; 32],
    pub current_tick_events: BoundedTickEventBuf<48>,
    pub last_hashes: ([u8; 32], [u8; 32], [u8; 32]),
    pub last_public_frame: PublicFrameV1,
    pub last_debug_frame: DebugOverlayFrameV1,
    pub pending_audit: AuditGroundTruthRecord,
    pub debug_ccd_hooks: CcdDebugHooks,
    pub debug_referee_override: Option<RefereeOverride>,
    transient_target_xy: [(f64, f64); 10],
    transient_epv_centi: [i16; 10],
    transient_debug_flags: [u8; 10],
    /// 散球起源于传球时的接球目标（ISS-013）：同一回合内由目标球员救回时记为
    /// 险些失手的传球完成，而不是重发回合建立事件。非规范状态，不参与哈希。
    /// Pre-impulse closing speed of the latest cross-team contact per slot (m/s);
    /// transient per tick, never hashed or serialized.
    transient_contact_closing_m_s: [f64; 10],
    /// Start-of-tick player velocities `(vx, vy, vz)` captured at `ReadyForPreTick` for
    /// checkpoint-safe intra-tick mechanical work (`|dv/dt|` and jump takeoff `mgh`) in Stage 7.
    transient_tick_start_vel: [[f64; 3]; 30],
    transient_tick_start_vel_valid: bool,
    /// Symmetric internal contact impulse magnitude (N·s) accumulated per court slot during this tick.
    transient_tick_contact_impulse_ns: [f64; 10],
    /// Bitmask of roster indices that started the current tick airborne (z > 0 or vz > 0).
    /// Prevents premature ground braking/steering on the landing tick before horizontal CCD completes.
    transient_airborne_tick_mask: u32,
    transient_def_rule_idx: u16,
    body_screen_contacts: [u8; 10],
    moving_screen_attempt: [bool; 10],
    screen_used_this_tick: bool,
    /// Transient audit latch: (possession_id, shooter_roster_idx) if the active windup
    /// shot began off a live ball screen (captured before windup revokes screen counters).
    pending_shot_off_screen: Option<(u32, u8)>,
    pub screen_observations: [Option<ScreenObservation>; 5],
    /// Emergence v2: 10 名场上球员的统一认知与执行外壳（Copy, 0-alloc, PLH1 TLV 持久化）。
    pub player_harnesses: [l3_cognition::PlayerHarness; 10],
    /// Emergence v2: 双方教练发给己方球员的共享战术意图先验（0-alloc）。
    pub coach_intents: [l4_coach::coach_intent::CoachIntent; 2],
    /// M7: 双方教练的本场动作效率账本（0-alloc, Copy, AEL1 TLV 持久化）。
    pub action_ledgers: [l4_coach::coach_intent::ActionEfficiencyLedger; 2],
    /// Public-observation on-ball switch tracker per team (ARCH §5.2 `SwitchIso`).
    /// Own-side coach sidecars (ARCH §10.5); engine-local, never part of `GameState`.
    /// Last decision's possession, global ball slot and roster identity. Cleared
    /// at the first discontinuity rather than allowing a later return to revive it.
    persistent_hold_semantics: bool,
    /// A phase chosen before movement is committed after this tick's old-phase
    /// CCD/screen observations. It is empty at every checkpoint boundary.
    decision_router: crate::decision::DecisionRouter,
    pub referee_profile: crate::decision::RefereeProfile,
    /// 双方当前回合战术链路状态（0-alloc, Copy，不参与 canonical_state_hash）。
    pub play_chain_states: [l3_cognition::PlayChainState; 2],
    /// 本场战术链路跃迁遥测流（仅在链路状态跃迁时追加，不参与 canonical_state_hash）。
    pub chain_events: Vec<l3_cognition::ChainTransitionEvent>,
    decision_tape: Vec<crate::decision::DecisionRecord>,
    diagnostic_probe: Option<DecisionDiagnosticProbe>,
    /// Basketball Lab: 锁定阵容并跳过死球自动换人（5v5 默认 false）。
    pub(crate) lock_lineups: bool,
    state_hash_scratch: Vec<u8>,
    event_wire_scratch: Vec<u8>,
}

impl SimulationEngine {
    /// Two defenders closer than this to the holder constitute a real double-team
    /// that ends a Hold commitment.
    #[allow(dead_code)]
    const HOLD_TRAP_RADIUS_M: f64 = 1.6;
    /// An outlet is worth looking at only within comfortable passing range.
    #[allow(dead_code)]
    const HOLD_OUTLET_RANGE_M: f64 = 9.0;
    /// A teammate with no defender closer than this is genuinely open.
    #[allow(dead_code)]
    const HOLD_OUTLET_COVER_M: f64 = 2.4;

    fn action_role_ids(action: &CompiledActionTrigger) -> ([u16; 16], usize) {
        let mut roles = [u16::MAX; 16];
        let mut len = 0usize;
        let mut push = |id: u16| {
            if !roles[..len].contains(&id) && len < roles.len() {
                roles[len] = id;
                len += 1;
            }
        };
        for step in action.steps.iter().flatten() {
            for primitive in step.primitives.iter().flatten() {
                match primitive {
                    CompiledCoopPrimitive::BallScreen {
                        handler_role,
                        screener_role,
                        ..
                    } => {
                        push(*handler_role);
                        push(*screener_role);
                    }
                    CompiledCoopPrimitive::Dho {
                        handler_role,
                        receiver_role,
                        ..
                    } => {
                        push(*handler_role);
                        push(*receiver_role);
                    }
                    CompiledCoopPrimitive::OffBallScreen {
                        screener_role,
                        beneficiary_role,
                        ..
                    } => {
                        push(*screener_role);
                        push(*beneficiary_role);
                    }
                    CompiledCoopPrimitive::GhostSlip {
                        actor_role,
                        beneficiary_role,
                        ..
                    } => {
                        push(*actor_role);
                        push(*beneficiary_role);
                    }
                    CompiledCoopPrimitive::PostSeal {
                        actor_role,
                        target_role,
                    } => {
                        push(*actor_role);
                        push(*target_role);
                    }
                    CompiledCoopPrimitive::InboundClear {
                        inbounder_role,
                        primary_receiver_role,
                        safety_receiver_role,
                    } => {
                        push(*inbounder_role);
                        push(*primary_receiver_role);
                        push(*safety_receiver_role);
                    }
                }
            }
        }
        (roles, len)
    }

    fn player_matches_role(&self, team_idx: usize, slot: usize, role_id: u16) -> bool {
        let Some(catalog) = self.tactical_catalog.as_ref() else {
            return false;
        };
        let Some(team) = catalog
            .team_gameplans
            .iter()
            .find(|plan| usize::from(plan.team_id) == team_idx)
        else {
            return false;
        };
        let Some((_, expr)) = team.role_defs.iter().find(|(id, _)| *id == role_id) else {
            return false;
        };
        let roster = self.state.team_states[team_idx].active_lineup_slots[slot % 5];
        if roster == crate::enums::ROSTER_IDX_NONE {
            return false;
        }
        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        crate::tactics::eval_player_role_expr(expr, snap)
    }

    fn player_role_score(&self, team_idx: usize, slot: usize, role_id: u16) -> f64 {
        let Some(catalog) = self.tactical_catalog.as_ref() else {
            return 0.0;
        };
        let Some(team) = catalog
            .team_gameplans
            .iter()
            .find(|plan| usize::from(plan.team_id) == team_idx)
        else {
            return 0.0;
        };
        let Some((_, expr)) = team.role_defs.iter().find(|(id, _)| *id == role_id) else {
            return 0.0;
        };
        let roster = self.state.team_states[team_idx].active_lineup_slots[slot % 5];
        if roster == crate::enums::ROSTER_IDX_NONE {
            return 0.0;
        }
        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        fn first_key(expr: &PredicateExpr) -> Option<u16> {
            match expr {
                PredicateExpr::Cmp { metric_key, .. } => Some(*metric_key),
                PredicateExpr::All(v) | PredicateExpr::Any(v) => v.iter().find_map(first_key),
                PredicateExpr::Not(inner) => first_key(inner),
            }
        }
        first_key(expr)
            .map(|key| crate::tactics::eval_slot_metric(snap, key))
            .unwrap_or(0.0)
    }

    fn slot_hunted_by_matchup(
        &self,
        team_idx: usize,
        slot: usize,
        predicates: &[PredicateExpr],
    ) -> bool {
        let def_idx = 1 - team_idx;
        let matchups = self.state.defense_plans[def_idx].matchups();
        let Some(def_pos) = matchups
            .iter()
            .position(|&off| usize::from(off) == slot % 5)
        else {
            return false;
        };
        let defender = self.state.team_states[def_idx].active_lineup_slots[def_pos];
        if defender == crate::enums::ROSTER_IDX_NONE {
            return false;
        }
        let snap = &self.teams[def_idx].players[usize::from(defender) % 15];
        predicates
            .iter()
            .any(|expr| crate::tactics::eval_player_role_expr(expr, snap))
    }

    fn bind_action_roles(
        &self,
        team_idx: usize,
        situation: GameSituation,
        action: &CompiledActionTrigger,
    ) -> [u16; 5] {
        let mut bindings = [u16::MAX; 5];
        let Some(catalog) = self.tactical_catalog.as_ref() else {
            return bindings;
        };
        let Some(team) = catalog
            .team_gameplans
            .iter()
            .find(|plan| usize::from(plan.team_id) == team_idx)
        else {
            return bindings;
        };
        let profile = team
            .situational_profiles
            .iter()
            .find(|profile| profile.situation == situation)
            .or_else(|| {
                team.situational_profiles
                    .iter()
                    .find(|profile| profile.situation == GameSituation::RegularHalfcourt)
            });
        let hunt_predicates: &[PredicateExpr] = profile
            .and_then(|profile| profile.matchup_hunt.as_ref())
            .filter(|hunt| hunt.prefer_ball_screen_with_hunted_matchup)
            .map(|hunt| hunt.target_opp_predicates.as_slice())
            .unwrap_or(&[]);
        let (needed_roles, needed_len) = Self::action_role_ids(action);
        let mut assigned = [false; 5];
        let mut role_bound = [false; 5];
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        // Pass 1: 优先将战术角色绑定给严格满足角色谓词的最佳在场球员
        for (ri, &role_id) in needed_roles[..needed_len].iter().enumerate() {
            let mut chosen: Option<usize> = None;
            let mut chosen_hunted = false;
            let mut chosen_score = f64::NEG_INFINITY;
            for slot in 0..5 {
                if assigned[slot] || lineup[slot] == crate::enums::ROSTER_IDX_NONE {
                    continue;
                }
                if !self.player_matches_role(team_idx, slot, role_id) {
                    continue;
                }
                let hunted = !hunt_predicates.is_empty()
                    && self.slot_hunted_by_matchup(team_idx, slot, hunt_predicates);
                let score = self.player_role_score(team_idx, slot, role_id);
                let better = chosen.is_none()
                    || (hunted && !chosen_hunted)
                    || (hunted == chosen_hunted && score > chosen_score);
                if better {
                    chosen = Some(slot);
                    chosen_hunted = hunted;
                    chosen_score = score;
                }
            }
            if let Some(slot) = chosen {
                bindings[slot] = role_id;
                assigned[slot] = true;
                role_bound[ri] = true;
            }
        }
        // Pass 2: 兜底最佳拟合（替补/非精英阵容不留 u16::MAX 空洞，按角色能力分最高补齐）
        for (ri, &role_id) in needed_roles[..needed_len].iter().enumerate() {
            if role_bound[ri] {
                continue;
            }
            let mut chosen: Option<usize> = None;
            let mut chosen_hunted = false;
            let mut chosen_score = f64::NEG_INFINITY;
            for slot in 0..5 {
                if assigned[slot] || lineup[slot] == crate::enums::ROSTER_IDX_NONE {
                    continue;
                }
                let hunted = !hunt_predicates.is_empty()
                    && self.slot_hunted_by_matchup(team_idx, slot, hunt_predicates);
                let score = self.player_role_score(team_idx, slot, role_id);
                let better = chosen.is_none()
                    || (hunted && !chosen_hunted)
                    || (hunted == chosen_hunted && score > chosen_score);
                if better {
                    chosen = Some(slot);
                    chosen_hunted = hunted;
                    chosen_score = score;
                }
            }
            if let Some(slot) = chosen {
                bindings[slot] = role_id;
                assigned[slot] = true;
            }
        }
        bindings
    }

    pub fn tactical_context(
        &self,
        team_idx: usize,
        situation: GameSituation,
    ) -> Option<ActiveTacticalContext> {
        let catalog = self.tactical_catalog.as_ref()?;
        let team_id = if team_idx < 2 {
            team_idx as u16
        } else {
            return None;
        };
        let mut context = route_tactical_context(catalog, team_id, situation)?;
        if let Some(action) = catalog.action_by_name(self.state.active_play_id[team_idx]) {
            context.action_id = action.action_id;
        }
        if let Some(action) = catalog.action(context.action_id) {
            context.role_bindings = self.bind_action_roles(team_idx, context.situation, action);
        }
        Some(context)
    }

    pub(super) fn active_tactical_action(&self, team_idx: usize) -> Option<&CompiledActionTrigger> {
        let context = self.tactical_context(team_idx, self.active_offensive_situation(team_idx))?;
        self.tactical_catalog.as_ref()?.action(context.action_id)
    }

    pub(in crate::engine) fn active_offensive_situation(&self, team_idx: usize) -> GameSituation {
        self.current_offensive_situation(
            team_idx,
            false,
            self.state.transition_window_ds[team_idx] > 0,
        )
    }

    pub(super) fn active_action_name(&self, team_idx: usize) -> PlayId {
        self.active_tactical_action(team_idx)
            .map_or_else(|| PlayId::from_str_lossy("freelance"), |action| action.name)
    }

    pub(in crate::engine) fn active_offball_screen_coverage(
        &self,
        def_idx: usize,
    ) -> Option<crate::config_ir::OffBallScreenCoverage> {
        let off_idx = 1 - def_idx;
        let gameplan = self.active_defense_gameplan(def_idx)?;
        let catalog = self.tactical_catalog.as_ref()?;
        let context = self.tactical_context(off_idx, self.active_offensive_situation(off_idx))?;
        let action = catalog.action(context.action_id)?;
        let primitive = action
            .steps
            .iter()
            .flatten()
            .flat_map(|step| step.primitives.iter().flatten())
            .find_map(|primitive| match primitive {
                CompiledCoopPrimitive::OffBallScreen {
                    style,
                    screener_role,
                    beneficiary_role,
                } => Some((*style, *screener_role, *beneficiary_role)),
                _ => None,
            });
        let (style, screener_role, beneficiary_role) = primitive?;
        let slot_for_role = |role: u16| {
            context
                .role_bindings
                .iter()
                .position(|&binding| binding == role)
        };
        let player_of_slot = |slot: usize| {
            let roster = self.state.team_states[off_idx].active_lineup_slots[slot % 5];
            (roster != crate::enums::ROSTER_IDX_NONE)
                .then(|| &self.teams[off_idx].players[usize::from(roster) % 15])
        };
        let target = slot_for_role(beneficiary_role)
            .and_then(player_of_slot)
            .or_else(|| {
                self.state.team_states[off_idx]
                    .active_lineup_slots
                    .iter()
                    .position(|&r| r != crate::enums::ROSTER_IDX_NONE)
                    .and_then(player_of_slot)
            })?;
        let screener = slot_for_role(screener_role).and_then(player_of_slot);
        let handler = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&slot| slot < 10 && slot / 5 == off_idx)
            .and_then(player_of_slot)
            .unwrap_or(target);
        let matchups = self.state.defense_plans[def_idx].matchups();
        let screener_def_slot = slot_for_role(screener_role).and_then(|off_slot| {
            matchups
                .iter()
                .position(|&off| usize::from(off) == off_slot % 5)
        });
        let screener_def = screener_def_slot
            .and_then(|def_slot| {
                let roster = self.state.team_states[def_idx].active_lineup_slots[def_slot];
                (roster != crate::enums::ROSTER_IDX_NONE)
                    .then(|| &self.teams[def_idx].players[usize::from(roster) % 15])
            })
            .unwrap_or(target);
        let handler_def = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .and_then(|owner| {
                context
                    .role_bindings
                    .iter()
                    .position(|&binding| binding == owner as u16)
            })
            .and_then(|_| {
                self.state
                    .ball
                    .owner_slot
                    .map(usize::from)
                    .and_then(|owner| {
                        matchups
                            .iter()
                            .position(|&off| usize::from(off) == owner % 5)
                    })
            })
            .and_then(|def_slot| {
                let roster = self.state.team_states[def_idx].active_lineup_slots[def_slot];
                (roster != crate::enums::ROSTER_IDX_NONE)
                    .then(|| &self.teams[def_idx].players[usize::from(roster) % 15])
            });
        let eval_ctx = crate::tactics::PnrEvalContext {
            handler,
            screener: screener.unwrap_or(target),
            screener_def,
            matchup_height_diff_cm: handler.physical.height_cm
                - handler_def
                    .map(|d| d.physical.height_cm)
                    .unwrap_or(handler.physical.height_cm),
            shot_clock_ds: f64::from(self.state.shot_clock_ds.unwrap_or(240)),
            game_clock_ds: f64::from(self.state.game_clock_ds),
            score_diff: f64::from(self.state.team_states[off_idx].score_on_court)
                - f64::from(self.state.team_states[def_idx].score_on_court),
            defender_fouls: 0.0,
        };
        gameplan
            .offball_screen_rules
            .iter()
            .find(|rule| {
                rule.style.is_none_or(|rule_style| rule_style == style)
                    && rule.predicates.iter().all(|predicate| {
                        crate::tactics::eval_predicate(predicate, &eval_ctx, target)
                    })
            })
            .map(|rule| rule.coverage)
    }

    pub(in crate::engine) fn active_spacing_topology(
        &self,
        team_idx: usize,
    ) -> Option<&CompiledSpacingTopology> {
        let context = self.tactical_context(team_idx, self.active_offensive_situation(team_idx))?;
        self.tactical_catalog.as_ref()?.spacing(context.spacing_id)
    }

    /// 返回当前进攻步骤对应的编译 `CompiledActionStep`（严格按 `play_phase_idx` 门控）。
    pub(in crate::engine) fn active_action_step(
        &self,
        team_idx: usize,
    ) -> Option<&crate::tactical_ir::CompiledActionStep> {
        let action = self.active_tactical_action(team_idx)?;
        let step_idx = usize::from(self.state.play_phase_idx[team_idx]);
        if step_idx >= usize::from(action.step_count) {
            return None;
        }
        action.steps.get(step_idx)?.as_ref()
    }

    /// 返回当前进攻步骤中的持球挡拆原语几何约束（若有）。
    pub(in crate::engine) fn active_step_ball_screen(
        &self,
        team_idx: usize,
    ) -> Option<(u16, u16, crate::tactical_ir::ScreenDirection, f32, f32, f32)> {
        let step = self.active_action_step(team_idx)?;
        step.primitives.iter().flatten().find_map(|p| match *p {
            CompiledCoopPrimitive::BallScreen {
                handler_role,
                screener_role,
                side,
                roll_bias,
                pop_bias,
                angle_bias_rad,
            } => Some((
                handler_role,
                screener_role,
                side,
                roll_bias,
                pop_bias,
                angle_bias_rad,
            )),
            _ => None,
        })
    }

    /// 返回当前进攻步骤中的无球掩护原语几何约束（若有）。
    pub(in crate::engine) fn active_step_offball_screen(
        &self,
        team_idx: usize,
    ) -> Option<(u16, u16, crate::tactical_ir::OffBallScreenStyle)> {
        let step = self.active_action_step(team_idx)?;
        step.primitives.iter().flatten().find_map(|p| match *p {
            CompiledCoopPrimitive::OffBallScreen {
                screener_role,
                beneficiary_role,
                style,
            } => Some((screener_role, beneficiary_role, style)),
            _ => None,
        })
    }

    pub(in crate::engine) fn active_action_has_post_seal(&self, team_idx: usize) -> bool {
        self.active_tactical_action(team_idx).is_some_and(|action| {
            action
                .steps
                .iter()
                .flatten()
                .flat_map(|step| step.primitives.iter().flatten())
                .any(|primitive| matches!(primitive, CompiledCoopPrimitive::PostSeal { .. }))
        })
    }

    pub(in crate::engine) fn team_rotation_script(
        &self,
        team_idx: usize,
    ) -> Option<&crate::config_ir::CompiledRotationScript> {
        self.tactical_catalog
            .as_ref()?
            .team_gameplans
            .get(team_idx)
            .map(|plan| &plan.rotation_script)
    }

    pub(in crate::engine) fn offensive_read_context(
        &self,
        team_idx: usize,
        slot: usize,
        shot_clock_ds: u16,
    ) -> crate::engine::l3_cognition::affordance::OffensiveReadContext {
        let Some(catalog) = self.tactical_catalog.as_ref() else {
            return crate::engine::l3_cognition::affordance::OffensiveReadContext::default();
        };
        let Some(context) =
            self.tactical_context(team_idx, self.active_offensive_situation(team_idx))
        else {
            return crate::engine::l3_cognition::affordance::OffensiveReadContext::default();
        };
        let rules = catalog.read_rule_set(context.read_rule_set_id);
        let def_idx = 1 - team_idx;
        let mut metrics = [None; 23];
        metrics[1] = Some(f64::from(shot_clock_ds));
        metrics[2] = Some(f64::from(self.state.game_clock_ds));
        metrics[3] = Some(
            f64::from(self.state.team_states[team_idx].score_on_court)
                - f64::from(self.state.team_states[def_idx].score_on_court),
        );
        if slot < 10 {
            let belief = &self.player_harnesses[slot].belief;
            let my_xy = belief.actors[slot].pos_xy;
            let roster = self.state.team_states[team_idx].active_lineup_slots[slot % 5];
            let my_snap = (roster != crate::enums::ROSTER_IDX_NONE)
                .then(|| &self.teams[team_idx].players[usize::from(roster) % 15]);
            let mut nearest_def_d = f64::INFINITY;
            let mut paint_defs = 0u8;
            let mut close_to_handler = 0u8;
            let handler_slot = self.state.ball.owner_slot.map(usize::from);
            let handler_xy = handler_slot
                .filter(|&hs| hs < 10 && hs / 5 == team_idx)
                .map(|hs| self.player_harnesses[hs].belief.actors[hs].pos_xy);
            for d_pos in 0..5 {
                let ds = &belief.actors[def_idx * 5 + d_pos];
                if !ds.active {
                    continue;
                }
                let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
                nearest_def_d = nearest_def_d.min(d);
                if self.geom.is_in_paint(
                    ds.pos_xy[0],
                    ds.pos_xy[1],
                    crate::rules::attack_direction(self.state.quarter, team_idx),
                    0.0,
                ) {
                    paint_defs = paint_defs.saturating_add(1);
                }
                if let Some(hxy) = handler_xy {
                    if libm::hypot(ds.pos_xy[0] - hxy[0], ds.pos_xy[1] - hxy[1]) < 1.85 {
                        close_to_handler = close_to_handler.saturating_add(1);
                    }
                }
            }
            metrics[17] = Some(nearest_def_d);
            metrics[18] = Some(f64::from(u8::from(close_to_handler >= 2)));
            metrics[22] = Some(f64::from(paint_defs));
            if let Some(snap) = my_snap {
                metrics[4] =
                    Some(6.5 + f64::from(snap.attributes[AttrIdx::ShotRange]) / 99.0 * 3.5);
            }
            let matchups = self.state.defense_plans[def_idx].matchups();
            if let Some(def_pos) = matchups
                .iter()
                .position(|&off| usize::from(off) == slot % 5)
            {
                let defender = self.state.team_states[def_idx].active_lineup_slots[def_pos];
                if defender != crate::enums::ROSTER_IDX_NONE {
                    let d_snap = &self.teams[def_idx].players[usize::from(defender) % 15];
                    if let Some(snap) = my_snap {
                        metrics[0] = Some(snap.physical.height_cm - d_snap.physical.height_cm);
                        metrics[19] = Some(
                            f64::from(snap.attributes[AttrIdx::TopSpeed])
                                - f64::from(d_snap.attributes[AttrIdx::TopSpeed]),
                        );
                    }
                    metrics[5] = Some(f64::from(
                        self.state.players[usize::from(defender)].personal_fouls,
                    ));
                }
            }
            let observed = self.intent.observed_coverage[team_idx];
            metrics[16] = Some(if observed == u8::MAX {
                0.0
            } else {
                f64::from(observed)
            });
            metrics[20] = Some(f64::from(u8::from(
                self.coach_intents[def_idx].shell_structure.is_zone(),
            )));
            metrics[21] = Some(f64::from(u8::from(
                self.state.full_court_press[def_idx]
                    || self.coach_intents[def_idx].ball_pressure_zone
                        == crate::engine::l4_coach::coach_intent::BallPressureZone::FullCourtPress,
            )));
        }
        let mut result =
            crate::engine::l3_cognition::affordance::evaluate_offensive_read_rules(rules, &metrics);
        if let Some(action_id) = result.chained_action_id {
            if let Some(action) = catalog
                .actions
                .iter()
                .find(|action| action.action_id == action_id)
            {
                // 仅读取当前激活步（或起手步）的合作原语，且将 [0, 1] 比例权重缩放到 PPP 调制尺度，
                // 避免 5-8 步分支战术把多步 roll_bias/pop_bias 无界叠加成 +0.8~+1.5 PPP 的虚假传球/外弹偏置。
                let step_idx = if context.action_id == action_id {
                    usize::from(self.state.play_phase_idx[team_idx])
                } else {
                    0
                };
                let active_step = action
                    .steps
                    .get(step_idx)
                    .and_then(|s| s.as_ref())
                    .or_else(|| action.steps.iter().flatten().next());
                let mut chain_roll = 0.0_f32;
                let mut chain_pop = 0.0_f32;
                let mut chain_screen = 0.0_f32;
                let mut chain_cut = 0.0_f32;
                let mut chain_action_pop = 0.0_f32;
                if let Some(step) = active_step {
                    for primitive in step.primitives.iter().flatten() {
                        match primitive {
                            CompiledCoopPrimitive::BallScreen {
                                roll_bias,
                                pop_bias,
                                ..
                            } => {
                                chain_roll = chain_roll.max(roll_bias * 0.12);
                                chain_pop = chain_pop.max(pop_bias * 0.08);
                                chain_screen = chain_screen.max(0.12);
                                chain_action_pop = chain_action_pop.max(pop_bias * 0.10);
                            }
                            CompiledCoopPrimitive::GhostSlip { pop_bias, .. } => {
                                chain_pop = chain_pop.max(pop_bias * 0.08);
                                chain_cut = chain_cut.max(0.10);
                                chain_action_pop = chain_action_pop.max(pop_bias * 0.10);
                            }
                            CompiledCoopPrimitive::Dho { .. } => {
                                chain_roll = chain_roll.max(0.06);
                                chain_screen = chain_screen.max(0.08);
                                chain_cut = chain_cut.max(0.08);
                            }
                            CompiledCoopPrimitive::OffBallScreen { .. } => {
                                chain_screen = chain_screen.max(0.12);
                                chain_cut = chain_cut.max(0.10);
                            }
                            _ => {}
                        }
                    }
                }
                result.bias.short_roll_pass_bias += chain_roll;
                result.bias.pop_out_bias += chain_pop;
                result.action_screen_bias += chain_screen;
                result.action_cut_bias += chain_cut;
                result.action_pop_bias += chain_action_pop;
            }
        }
        // 统一物理尺度钳位：战术阅读偏置只应作为 EPV 物理场的微调（<= 0.25 PPP），绝不能压过真实投篮/突破期望得分
        result.bias.pullup_3_bias = result.bias.pullup_3_bias.clamp(-0.25, 0.25);
        result.bias.downhill_drive_bias = result.bias.downhill_drive_bias.clamp(-0.25, 0.25);
        result.bias.short_roll_pass_bias = result.bias.short_roll_pass_bias.clamp(-0.25, 0.25);
        result.bias.pop_out_bias = result.bias.pop_out_bias.clamp(-0.25, 0.25);
        result.bias.post_punish_bias = result.bias.post_punish_bias.clamp(-0.25, 0.25);
        result.bias.weakside_cut_bias = result.bias.weakside_cut_bias.clamp(-0.25, 0.25);
        result.bias.swing_reset_bias = result.bias.swing_reset_bias.clamp(-0.25, 0.25);
        result.action_screen_bias = result.action_screen_bias.clamp(0.0, 0.20);
        result.action_cut_bias = result.action_cut_bias.clamp(0.0, 0.20);
        result.action_pop_bias = result.action_pop_bias.clamp(0.0, 0.20);
        result
    }
    #[inline]
    pub(crate) fn first_active_pos(&self, side: usize) -> usize {
        let slots = self.state.team_states[side].active_lineup_slots;
        for (pos, &r) in slots.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                return pos;
            }
        }
        0
    }

    /// 返回某队最后一个活跃槽位下标（0..5）；若全空则回退 4（0-alloc）。
    #[inline]
    pub(crate) fn last_active_pos(&self, side: usize) -> usize {
        let slots = self.state.team_states[side].active_lineup_slots;
        for pos in (0..5).rev() {
            if slots[pos] != ROSTER_IDX_NONE {
                return pos;
            }
        }
        4
    }

    /// 返回某队第一个活跃球员的 roster 下标；若全空则返回 `ROSTER_IDX_NONE`（0-alloc）。
    #[inline]
    pub(crate) fn first_active_roster(&self, side: usize) -> u8 {
        let slots = self.state.team_states[side].active_lineup_slots;
        for &r in &slots {
            if r != ROSTER_IDX_NONE {
                return r;
            }
        }
        ROSTER_IDX_NONE
    }

    /// 返回某队最后一个活跃球员的 roster 下标；若全空则返回 `ROSTER_IDX_NONE`（0-alloc）。
    #[inline]
    pub(crate) fn last_active_roster(&self, side: usize) -> u8 {
        let slots = self.state.team_states[side].active_lineup_slots;
        for pos in (0..5).rev() {
            if slots[pos] != ROSTER_IDX_NONE {
                return slots[pos];
            }
        }
        ROSTER_IDX_NONE
    }

    /// 返回某队当前在场活跃槽位数量（0..=5，0-alloc）。
    #[inline]
    pub fn active_slot_count(&self, side: usize) -> usize {
        let mut count = 0usize;
        for &r in &self.state.team_states[side].active_lineup_slots {
            if r != ROSTER_IDX_NONE {
                count += 1;
            }
        }
        count
    }

    /// Enable the optional read-only 5-stage decision diagnostic probe.
    /// Does not affect RNG, `GameState`, or `rolling_hash`.
    pub fn enable_decision_diagnostic(&mut self, config: DecisionDiagnosticConfig) {
        self.diagnostic_probe = Some(DecisionDiagnosticProbe::new(config));
    }

    /// Disable the read-only 5-stage decision diagnostic probe and clear buffered records.
    pub fn disable_decision_diagnostic(&mut self) {
        self.diagnostic_probe = None;
    }

    /// Borrow all diagnostic records captured so far.
    pub fn diagnostic_records(&self) -> &[DecisionDiagnosticRecord] {
        self.diagnostic_probe
            .as_ref()
            .map_or(&[], |probe| probe.records.as_slice())
    }

    /// Take all diagnostic records captured so far, leaving the probe enabled with an empty buffer.
    pub fn take_diagnostic_records(&mut self) -> Vec<DecisionDiagnosticRecord> {
        self.diagnostic_probe
            .as_mut()
            .map_or_else(Vec::new, |probe| core::mem::take(&mut probe.records))
    }

    #[inline]
    pub(in crate::engine) fn should_diagnose_player(&self, roster_idx: u8) -> bool {
        self.diagnostic_probe
            .as_ref()
            .is_some_and(|probe| probe.config.matches(self.state.sim_tick, roster_idx))
    }

    pub fn first_policy_rejection(&self) -> Option<PolicyRejection> {
        self.first_policy_rejection
    }

    pub(in crate::engine) fn policy_side(team_idx: usize) -> decision::TeamSide {
        if team_idx == 0 {
            decision::TeamSide::Home
        } else {
            decision::TeamSide::Away
        }
    }

    fn player_policy_slot(&self, roster: u8) -> Option<u8> {
        self.state
            .players
            .get(usize::from(roster))?
            .on_court_slot
            .map(|slot| slot % 5)
    }

    /// Whether an accepted `Hold` is still a live commitment for this holder.
    ///
    fn player_policy_observation(
        &self,
        team_idx: usize,
        roster: u8,
    ) -> execution_hooks::PlayerDecision {
        let player = &self.state.players[usize::from(roster)];
        execution_hooks::PlayerDecision {
            side: Self::policy_side(team_idx),
            roster,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            position_m: [player.x_m, player.y_m],
            facing_rad: player.facing_rad,
        }
    }

    /// The on-ball holder's observation. Visible facts only: its own footwork and
    /// control, its teammates' positions and how closely they are guarded, the two
    /// clocks, the score, the rule-authoritative attack direction and the action it
    /// is already executing. No opponent plan, tendency or assignment is copied in.
    pub(super) fn on_ball_observation(
        &self,
        off_idx: usize,
        owner_r: u8,
        attack_dir: f64,
        def_idx: usize,
    ) -> execution_hooks::OnBallObservation {
        let player = &self.state.players[usize::from(owner_r)];
        let fw = &player.footwork;
        let order = self.state.team_states[off_idx].active_lineup_slots;
        let (ox, oy) = (player.x_m, player.y_m);
        let mut outlets = [None; 5];
        for (slot, &roster) in order.iter().enumerate() {
            if roster == ROSTER_IDX_NONE || roster == owner_r {
                continue;
            }
            let teammate = &self.state.players[usize::from(roster)];
            let nearest = self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(|&d| d != ROSTER_IDX_NONE)
                .map(|d| {
                    let defender = &self.state.players[usize::from(d)];
                    libm::hypot(defender.x_m - teammate.x_m, defender.y_m - teammate.y_m)
                })
                .fold(f64::INFINITY, f64::min);
            outlets[slot] = Some(execution_hooks::VisibleOutlet {
                slot: slot as u8,
                roster,
                position_m: [teammate.x_m, teammate.y_m],
                distance_m: libm::hypot(teammate.x_m - ox, teammate.y_m - oy),
                nearest_defender_m: nearest.is_finite().then_some(nearest),
            });
        }
        execution_hooks::OnBallObservation {
            player: self.player_policy_observation(off_idx, owner_r),
            quarter: self.state.quarter,
            score: [
                self.state.team_states[0].score_on_court,
                self.state.team_states[1].score_on_court,
            ],
            attack_direction: attack_dir,
            holder: execution_hooks::HolderState {
                dribble_status: fw.dribble_status,
                steps_since_gather: fw.steps_since_gather,
                pivot_lifted_for_shot_or_pass: fw.pivot_lifted_for_shot_or_pass,
                both_feet_locked: fw.pivot_foot == PivotFoot::LockedBothFeetAfterStep1JumpStop
                    || fw.landed_simultaneously_after_step1,
                feet_set_ticks: player.feet_set_ticks,
                airborne: player.z_m > 0.02,
                paint_timer_ds: player.paint_timer_ds.min(u16::from(u8::MAX)) as u8,
            },
            outlets,
            action_state: player.action_state,
            action_timer_ds: player.action_timer_ds.min(u16::from(u8::MAX)) as u8,
            has_active_play: self.active_tactical_action(off_idx).is_some(),
            play_phase_idx: self.state.play_phase_idx[off_idx],
        }
    }

    pub(super) fn team_policy_observation(&self, team_idx: usize) -> execution_hooks::TeamDecision {
        execution_hooks::TeamDecision {
            side: Self::policy_side(team_idx),
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            quarter: self.state.quarter,
            score: self
                .state
                .team_states
                .each_ref()
                .map(|team| team.score_on_court),
            lineup: self.state.team_states[team_idx]
                .active_lineup_slots
                .map(|r| (r != ROSTER_IDX_NONE).then_some(r % 15)),
        }
    }

    pub(super) fn accept_policy<P: execution_hooks::DecisionPoint>(
        &mut self,
        team_idx: usize,
        proposed: Result<Option<P::Output>, execution_hooks::DecisionError>,
    ) -> Option<P::Output> {
        Self::accept_policy_at::<P>(
            &mut self.first_policy_rejection,
            self.state.sim_tick,
            team_idx,
            proposed,
        )
    }

    fn accept_policy_at<P: execution_hooks::DecisionPoint>(
        rejection: &mut Option<PolicyRejection>,
        tick: u32,
        team_idx: usize,
        proposed: Result<Option<P::Output>, execution_hooks::DecisionError>,
    ) -> Option<P::Output> {
        match proposed {
            Ok(value) => value,
            Err(error) => {
                rejection.get_or_insert(PolicyRejection {
                    tick,
                    side: Self::policy_side(team_idx),
                    point: P::ID,
                    error,
                });
                None
            }
        }
    }

    /// Whether this live-ball tick counts as a dribble for `dribbles_since_catch`:
    /// only while the ball is actually being dribbled, not while it is held
    /// through the catch settle or the shot windup. Both the assist credit and
    /// the L2M "has the offense advanced the ball" check read that counter.
    pub(super) fn dribble_movement_counts(
        ball_state: BallState,
        speed_m_s: f64,
        action_state: PlayerActionState,
    ) -> bool {
        ball_state == BallState::Dribble
            && (speed_m_s > 0.7
                || matches!(
                    action_state,
                    PlayerActionState::Drive | PlayerActionState::PostBackdown
                ))
    }

    /// Deterministically step 1 tick across the 8-stage pipeline (§3.1 / §3.3).
    pub fn step(&mut self, sink: &mut impl SimSink) -> StepStatus {
        match self.state.cursor {
            EngineCursor::GameFinished => {
                if self.state.end_reason == Some(GameEndReason::DeterminismInvariantViolation) {
                    return StepStatus::Aborted {
                        tick: self.state.sim_tick,
                        reason: DeterminismViolationKind::RngCounterSaturated,
                    };
                }
                return StepStatus::Finished {
                    tick: self.state.sim_tick,
                };
            }
            EngineCursor::PendingForfeitFinalize { .. } => {
                return self.run_stage8(sink, false);
            }
            EngineCursor::PausedInPostWhistle {
                window_open_tick,
                ruling_id,
            } => {
                let closed = self.state.active_pending_ruling.as_ref().is_none_or(|r| {
                    matches!(r.window_state, ChallengeWindowState::ClosedCommitted)
                });
                if !closed {
                    let ws = self
                        .state
                        .active_pending_ruling
                        .as_ref()
                        .map_or(ChallengeWindowState::Open, |r| r.window_state);
                    return StepStatus::AwaitingPostWhistle {
                        window_open_tick,
                        ruling_id,
                        window_state: ws,
                    };
                }
                // Stage 6c -> Stage 7 -> Stage 8
                self.execute_commit_point();
                return self.finish_tick_with_dynamics(sink);
            }
            EngineCursor::ReadyForPreTick => {
                self.state.game_clock_ticked_this_step = false;
                self.transient_epv_centi = [0; 10];
                self.transient_debug_flags = [0; 10];
                self.transient_def_rule_idx = 0xFFFF;
                self.transient_tick_contact_impulse_ns = [0.0; 10];
                for (dst, p) in self
                    .transient_tick_start_vel
                    .iter_mut()
                    .zip(self.state.players.iter())
                {
                    *dst = [p.vx_m_s, p.vy_m_s, p.vz_m_s];
                }
                self.transient_tick_start_vel_valid = true;
                self.screen_observations = [None; 5];
                self.screen_used_this_tick = false;
            }
        }

        // Safety cap max_sim_ticks = 200_000
        if self.state.sim_tick >= MAX_SIM_TICKS {
            self.end_game_normal_or_cap(GameEndReason::MaxSimTicksExceeded);
            return self.run_stage8(sink, false);
        }

        // Decay transient ball FX flags and physical body-contact timers once per discrete step
        if self.state.ball_fx_timer_ds > 0 {
            self.state.ball_fx_timer_ds -= 1;
            if self.state.ball_fx_timer_ds == 0 {
                self.state.ball_fx_flags = 0;
            }
        }
        for c in self.state.slot_contact_timer_ds.iter_mut() {
            if *c > 0 {
                *c -= 1;
            }
        }

        // A committed stoppage ends off-ball routes before any policy is asked.

        // Stage 1: policy controls run before the original PreTick command queue.
        self.apply_ready_policy_switches();
        let cur_tick = self.state.sim_tick;
        let ready = self
            .state
            .command_queue
            .pop_ready_for_tick_phase(cur_tick, CommandPhase::PreTick);
        for (idx, cmd) in ready.iter().enumerate() {
            if let CommandPayload::Player(PlayerCoachCommand::ForfeitMatch) = cmd.payload {
                // Emit 0x18 (0x0A) for remaining already-dequeued PreTick commands on this tick (<= 7)
                for rem in &ready[idx + 1..] {
                    self.push_event(GameRecordEventPayload::AnchoredCommandAbortedRecord {
                        ingress_seq: rem.ingress_seq,
                        side: rem.side as u8,
                        abort_reason_code: CommandAbortReason::SupercededByLaterForfeit as u8,
                        cmd_tag: rem.payload.cmd_tag(),
                    });
                }
                self.execute_forfeit_match(cmd.side, sink);
                return self.run_stage8(sink, false);
            }
            self.execute_pretick_command(*cmd);
        }

        // Handle 1-Tick DeadTime states (Timeout / PeriodBreak) directly
        if self.state.game_phase == GamePhase::Timeout {
            self.step_deadtime_timeout();
            return self.finish_tick_with_dynamics(sink);
        }
        if self.state.game_phase == GamePhase::PeriodBreak {
            self.step_deadtime_period_break();
            return self.finish_tick_with_dynamics(sink);
        }

        if self.state.game_phase == GamePhase::InboundSetup
            && self
                .state
                .inbound_context
                .as_ref()
                .is_some_and(|inbound| !inbound.inbound_touched_court_player)
        {
            self.consume_fiba_scoring_reviews();
        }

        // Stage 2: Coach & Rotation (AI subs on deadballs)
        if !self.lock_lineups {
            self.execute_stage2_coach_and_rotation();
            if matches!(
                self.state.game_phase,
                GamePhase::FreeThrows | GamePhase::InboundSetup | GamePhase::JumpBall
            ) && self.check_fiba_loss_by_default()
            {
                return self.finish_tick_with_dynamics(sink);
            }
        }

        // Stage 3 & 4 & 5 & 6a (with RNG budget protection)
        match self.execute_stages_3_to_6a() {
            Ok(()) => {}
            Err(rng_err) => return self.abort_match_determinism(rng_err, sink),
        }

        // Stage 6a check: if active_pending_ruling was created and system quota allows opening window
        if self.state.active_pending_ruling.is_some() {
            self.consume_fiba_scoring_reviews();
            if self.state.system_commands_accepted_count < MAX_SYSTEM_COMMANDS_PER_GAME {
                let r = self.state.active_pending_ruling.as_ref().unwrap();
                let rid = r.ruling_id;
                let ws = r.window_state;
                self.state.cursor = EngineCursor::PausedInPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                };
                self.emit_new_events_to_sink(sink);
                return StepStatus::AwaitingPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                    window_state: ws,
                };
            } else {
                let rid = self
                    .state
                    .active_pending_ruling
                    .as_ref()
                    .map_or(0, |r| r.ruling_id);
                self.pending_audit.warnings.push(
                    AuditWarning::SystemCommandQuotaExhaustedWindowBypassed {
                        tick: cur_tick,
                        ruling_id: rid,
                    },
                );
                if let Some(ref mut r) = self.state.active_pending_ruling {
                    r.window_state = ChallengeWindowState::ClosedCommitted;
                }
            }
        }

        // Stage 6c -> Stage 7 -> Stage 8
        self.execute_commit_point();
        let status = self.finish_tick_with_dynamics(sink);
        if let Some(owner_slot) = self.state.ball.owner_slot {
            let team = usize::from(owner_slot) / 5;
            let pos = usize::from(owner_slot) % 5;
            let roster = self.state.team_states[team].active_lineup_slots[pos];
            if roster != ROSTER_IDX_NONE {
                if let Some(actor) = self
                    .intent
                    .strict_policy
                    .as_mut()
                    .and_then(|state| state.actors[usize::from(roster)].as_mut())
                {
                    actor.movement = crate::intent::MoveCommitment::default();
                }
            }
        }
        status
    }

    pub fn set_decision_router(&mut self, router: crate::decision::DecisionRouter) {
        self.decision_router = router;
    }

    pub fn decision_router(&self) -> &crate::decision::DecisionRouter {
        &self.decision_router
    }

    pub fn decision_tape(&self) -> &[crate::decision::DecisionRecord] {
        &self.decision_tape
    }

    fn execute_stages_3_to_6a(&mut self) -> Result<(), RngBudgetExceeded> {
        match self.state.game_phase {
            GamePhase::JumpBall => self.step_jump_ball(),
            GamePhase::InboundSetup => self.step_inbound_setup(),
            GamePhase::FreeThrows => self.step_free_throws(),
            GamePhase::ShotInFlight => self.step_shot_in_flight(),
            GamePhase::ReboundScramble => self.step_rebound_scramble(),
            GamePhase::LiveBall => self.step_live_ball(),
            _ => Ok(()),
        }
    }

    pub(super) fn player_has_pending_shot(&self, roster: u8) -> bool {
        self.state
            .ball
            .pending_release
            .is_some_and(|pending| pending.shooter_roster_idx == roster)
    }

    pub(super) fn is_player_in_shot_ground_prep(&self, roster: u8) -> bool {
        self.state.shot_lifecycle.phase == ShotPhase::GroundPrep
            && self.player_has_pending_shot(roster)
    }

    /// Transition an active `GroundPrep` shot into `AirRise` once `takeoff_at_tick`
    /// is reached, immediately before vertical kinematics integrate upward flight.
    /// Legacy mid-windup states (`pending_release.is_some()` with `ShotPhase::None`)
    /// are intentionally skipped so pre-SHL1 V2 checkpoints retain legacy behavior.
    pub(in crate::engine) fn advance_shot_phase_before_vertical(&mut self) {
        if self.state.shot_lifecycle.phase != ShotPhase::GroundPrep {
            return;
        }
        let Some(pending) = self.state.ball.pending_release else {
            self.clear_pending_shot();
            return;
        };
        let Some(takeoff_tick) = self.state.shot_lifecycle.takeoff_at_tick else {
            return;
        };
        if self.state.sim_tick < takeoff_tick {
            return;
        }
        let Some(owner_slot) = self.state.ball.owner_slot else {
            self.clear_pending_shot();
            return;
        };
        let owner_team = usize::from(owner_slot) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[usize::from(owner_slot) % 5];
        if owner_r != pending.shooter_roster_idx || usize::from(owner_r) >= self.state.players.len()
        {
            self.clear_pending_shot();
            return;
        }
        let rank = usize::from(owner_r) % 15;
        let action_state = self.state.players[usize::from(owner_r)].action_state;
        let takeoff = self
            .teams
            .get(owner_team)
            .and_then(|team| team.players.get(rank))
            .map_or(2.2, |snap| {
                shot_forms::shot_takeoff_for_action(snap, action_state)
            });
        let sim_tick = self.state.sim_tick;
        let game_clock_ds = self.state.game_clock_ds;
        let shooter = &mut self.state.players[usize::from(owner_r)];
        if shooter.footwork.foot_touched_down_while_lifted
            && shooter.footwork.release_tick.is_none()
        {
            return;
        }
        let captured_snapshot = if self.shot_kinematics.is_some() {
            let attack_dir = crate::rules::attack_direction(self.state.quarter, owner_team);
            let rim_xy = self.geom.rim_xy(attack_dir);
            let horiz_speed_m_s = libm::hypot(shooter.vx_m_s, shooter.vy_m_s);
            let rim_dx = rim_xy.0 - shooter.x_m;
            let rim_dy = rim_xy.1 - shooter.y_m;
            let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
                let rim_angle = libm::atan2(rim_dy, rim_dx);
                crate::physics::wrap_angle_pi(rim_angle - shooter.facing_rad)
                    .abs()
                    .min(core::f64::consts::PI)
            } else {
                0.0
            };
            Some(crate::TakeoffKinematicsSnapshot {
                horiz_speed_m_s,
                facing_err_rad,
                takeoff_tick: sim_tick,
            })
        } else {
            None
        };
        self.state.shot_lifecycle.phase = ShotPhase::AirRise;
        self.state.shot_lifecycle.takeoff_snapshot = captured_snapshot;
        // The gather was already registered when the shot was committed. Keep
        // this pre-vertical transition free of a second gather side effect.
        shooter.footwork.gather_tick.get_or_insert(sim_tick);
        shooter
            .footwork
            .gather_game_clock_ds
            .get_or_insert(game_clock_ds);
        shooter.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        shooter.footwork.jump_tick = Some(sim_tick);
        if shooter.footwork.pivot_foot != PivotFoot::Unset {
            shooter.footwork.pivot_lifted_for_shot_or_pass = true;
        }
        shooter.footwork.foot_touched_down_while_lifted = false;
        shooter.footwork.release_tick = None;
        if shooter.z_m <= 0.0 && shooter.vz_m_s <= 0.0 {
            shooter.vz_m_s = takeoff;
        }
    }

    fn step_live_ball(&mut self) -> Result<(), RngBudgetExceeded> {
        // Preserve the previous tick's dribble-ball observation before owner sync rebuilds
        // the nominal bounce arc at the end of this tick.
        let previous_ball_state = self.state.ball.ball_state;
        let previous_ball_z_m = self.state.ball.position_m[2];
        self.advance_shot_phase_before_vertical();
        self.step_player_vertical_kinematics();
        // Advance clocks 1 tick (0.1 s)
        let (_, gc_exp, sc_exp) = advance_clocks_sub_ds(&mut self.state, 1.0);
        if gc_exp {
            self.handle_period_expiration();
            return Ok(());
        }
        if sc_exp {
            self.trigger_shot_clock_violation();
            return Ok(());
        }

        if self.state.possession_side.is_none() {
            self.step_loose_jump_ball();
            return Ok(());
        }

        // Handle PassFlight in progress with real 3D corridor interception, deflections, kicked balls, and bobbles
        if let Some(pass) = self.state.ball.pass_ctx.take() {
            return self.step_live_ball_pass_flight(pass);
        }

        let off_side = self.state.possession_side.unwrap_or(CommandSide::Home);
        let off_idx = off_side.team_index().unwrap_or(0);
        let def_idx = 1 - off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);

        // L2 规则层活球转换时间窗口递减（Clear Path / Transition Take Foul）
        self.tick_live_transition_window(off_idx);
        // 若投篮人已腾空且贴地防守人已侵入其落地点圆柱体，先于本拍起跳动作裁决着陆区侵犯
        if let Some(pending) = self.state.ball.pending_release {
            if self.landing_zone_foul_during_windup(off_idx, pending.shooter_roster_idx)? {
                return Ok(());
            }
        }
        // Emergence v2: 全队 10 人统一 L3 认知流水线 (Perception -> Affordance -> Policy -> Motor)
        self.step_l3_cognition(off_idx, def_idx);

        // Update player positions with Swept CCD. The old play phase remains
        // active through this call so a contact on the handoff tick is consumed
        // by its existing screen assignment before the new node is committed.
        let contact_pairs = self.step_player_kinematics_and_ccd(off_idx, def_idx)?;
        self.update_grounded_oob_tracking();

        if let Some(owner_slot) = self.state.ball.owner_slot {
            self.step_live_ball_owner_rules_and_decision(
                LiveOwnerStepContext {
                    off_side,
                    off_idx,
                    def_idx,
                    owner_slot,
                    attack_dir,
                    previous_ball_state,
                    previous_ball_z_m,
                },
                contact_pairs.as_slice(),
            )?;
            // Ownership can change inside the owner/rules stage (catch, steal,
            // or pass completion). Remove any route that became stale in this
            // same tick, rather than waiting for the next movement window.
            if usize::from(owner_slot) / 5 == off_idx {
                let roster = self.state.team_states[off_idx].active_lineup_slots
                    [usize::from(owner_slot) % 5];
                if roster != ROSTER_IDX_NONE {
                    if let Some(actor) = self
                        .intent
                        .strict_policy
                        .as_mut()
                        .and_then(|state| state.actors[usize::from(roster)].as_mut())
                    {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }

        Ok(())
    }

    /// L2 规则层活球转换时间窗口递减（每 live tick 含 PassFlight 调用）。
    pub(in crate::engine) fn tick_live_transition_window(&mut self, off_idx: usize) {
        let timer = &mut self.state.transition_window_ds[off_idx];
        if *timer == 0 {
            return;
        }
        *timer -= 1;
        if self.state.ball_in_frontcourt && *timer <= 20 {
            let settled = self.state.ball.owner_slot.is_some_and(|slot| {
                let team = usize::from(slot) / 5;
                let pos = usize::from(slot) % 5;
                let r = self.state.team_states[team].active_lineup_slots[pos];
                r != ROSTER_IDX_NONE && {
                    let p = &self.state.players[usize::from(r)];
                    libm::hypot(p.vx_m_s, p.vy_m_s) < 2.0
                }
            });
            if settled {
                *timer = 0;
            }
        }
    }

    fn update_grounded_oob_tracking(&mut self) {
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let Some(r) = self.state.team_states[team_idx].roster_at(p_pos) else {
                    continue;
                };
                let p = &mut self.state.players[usize::from(r)];
                if p.z_m <= 0.02 {
                    if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                        p.oob_reentry_pending = true;
                    } else if libm::fabs(p.x_m) <= self.geom.half_length_m - 0.05
                        && libm::fabs(p.y_m) <= self.geom.half_width_m - 0.05
                    {
                        p.oob_reentry_pending = false;
                    }
                }
            }
        }
    }

    fn step_live_ball_owner_rules_and_decision(
        &mut self,
        ctx: LiveOwnerStepContext,
        contact_pairs: &[(u8, u8)],
    ) -> Result<(), RngBudgetExceeded> {
        let LiveOwnerStepContext {
            off_side,
            off_idx,
            def_idx,
            owner_slot,
            attack_dir,
            previous_ball_state,
            previous_ball_z_m,
        } = ctx;
        let owner_team = (owner_slot as usize) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[(owner_slot as usize) % 5];
        let (ox, oy, oz, o_vx, o_vy, o_oob, facing) = {
            let p = &self.state.players[owner_r as usize];
            (
                p.x_m,
                p.y_m,
                p.z_m,
                p.vx_m_s,
                p.vy_m_s,
                p.oob_reentry_pending,
                p.facing_rad,
            )
        };

        // 1. Live-ball Out-of-Bounds violation (`VIO_OOB`)
        if oz <= 0.02 && (self.geom.is_out_of_bounds(ox, oy) || o_oob) {
            self.trigger_oob_violation(ox, oy, Some(owner_slot), off_side, false, false);
            return Ok(());
        }

        // 2. Backcourt violation (`VIO_BACKCOURT`) & 8-second count (`VIO_8S`)
        let held_ball_x = ox + libm::cos(facing) * 0.28;
        if self.state.ball_in_frontcourt
            && oz <= 0.02
            && self.player_control_touches_backcourt(owner_team, owner_r, held_ball_x)
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, owner_r);
            return Ok(());
        }
        if !self.state.ball_in_frontcourt
            && self.player_control_is_in_frontcourt(owner_team, owner_r, held_ball_x)
        {
            self.state.ball_in_frontcourt = true;
            self.state.backcourt_8s_timer_ds = 0;
            self.interrupt_harnesses_on_world_event(
                crate::engine::l3_cognition::harness::abort_flags::ALL_LIVE_EVENTS,
            );
        } else if !self.state.ball_in_frontcourt && self.advance_backcourt_count(off_side, owner_r)
        {
            return Ok(());
        }

        // 3. Physical contact fouls (Charge / Blocking / Illegal Screen)
        if self.evaluate_live_contact_fouls(off_idx, def_idx, contact_pairs)? {
            return Ok(());
        }
        // 3a. 活球持球紧逼对抗切球抢断与下手犯规（FOUL_REACH_COMMON）博弈裁决
        if self.evaluate_live_onball_steal_and_reach(off_idx, def_idx, owner_r, ox, oy)? {
            return Ok(());
        }
        // 3a2. L4 战术故意犯规 / HackTarget 执行链路（0-alloc，经由 L2 open_pending_ruling 触发升级判定）
        if self.commit_defensive_intentional_foul(
            off_side,
            off_idx,
            def_idx,
            owner_slot,
            owner_r,
            (ox, oy),
        ) {
            return Ok(());
        }
        // 3b. Official error and flopping: independent referee-noise slots
        // (cid 0xFF -> slot 32, cid 0x0F -> slot 15) never shift a budgeted draw.
        if self.inadvertent_whistle_fires()? {
            return Ok(());
        }
        if self.flopping_fires(contact_pairs)? {
            return Ok(());
        }

        // 4. Live dribble carry/palming (mapped to the frozen generic traveling RuleCode)
        let ball_height_above_owner = previous_ball_z_m - oz;
        if previous_ball_state == BallState::Dribble
            && dribble_carry_violation(
                self.state.players[usize::from(owner_r)]
                    .footwork
                    .dribble_status,
                ball_height_above_owner,
                oz,
            )
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
            return Ok(());
        }

        // 5. Dribble step tracking & Travel violation (`VIO_TRAVEL`)
        {
            let spd = libm::hypot(o_vx, o_vy);
            let under_pressure = self.is_owner_dribble_pressured(owner_slot, def_idx, ox, oy);
            let owner_p = &mut self.state.players[owner_r as usize];
            l1_physics::kinematics::advance_dribble_cadence(
                owner_p,
                self.state.ball.ball_state,
                spd,
                under_pressure,
            );
            if owner_p.footwork.foot_touched_down_while_lifted
                && !crate::tactics::release_clears_pivot_lift(&owner_p.footwork)
            {
                self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                return Ok(());
            }
            if tracks_held_ball_footfalls(&owner_p.footwork) {
                let (px_m, py_m) = owner_p
                    .footwork
                    .pivot_pos_mm
                    .map_or((ox, oy), |(xmm, ymm)| {
                        (xmm as f64 / 1000.0, ymm as f64 / 1000.0)
                    });
                if libm::hypot(ox - px_m, oy - py_m) >= 0.95 {
                    // 移动方向偏向哪一侧由速度与朝向的叉积符号决定
                    let moving_left = o_vx * libm::sin(owner_p.facing_rad)
                        - o_vy * libm::cos(owner_p.facing_rad)
                        > 0.0;
                    let pivot_already_lifted = owner_p.footwork.pivot_lifted_for_shot_or_pass
                        && owner_p.footwork.release_tick.is_none();
                    let (pivot_foot, steps, outcome) =
                        crate::tactics::advance_footwork_step(&owner_p.footwork, moving_left);
                    owner_p.footwork.pivot_foot = pivot_foot;
                    owner_p.footwork.steps_since_gather = steps;
                    // A legal step by the non-pivot foot does not move the pivot's anchor.
                    if !pivot_already_lifted {
                        if let (Ok((qpx, _)), Ok((qpy, _))) = (quantize_mm(ox), quantize_mm(oy)) {
                            owner_p.footwork.pivot_pos_mm = Some((qpx, qpy));
                        }
                    }
                    match outcome {
                        crate::tactics::PivotOutcome::Travel => {
                            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                            return Ok(());
                        }
                        crate::tactics::PivotOutcome::MustRelease => {
                            owner_p.footwork.pivot_lifted_for_shot_or_pass = true;
                        }
                        crate::tactics::PivotOutcome::Legal => {}
                    }
                }
            }
        }

        // 6. NBA 5-second back-to-basket (`VIO_5S_POST`) & FIBA 5-second closely-guarded (`VIO_5S_CLOSELY_GUARDED`)
        if self.ruleset.clocks.back_to_basket_zone != 0
            && self.state.ball_in_frontcourt
            && self.state.game_clock_running
            && self.state.players[owner_r as usize].action_state == PlayerActionState::PostBackdown
            && (self.geom.half_length_m - ox * attack_dir) <= self.geom.paint_length_m
        {
            self.state.back_to_basket_timer_ds =
                self.state.back_to_basket_timer_ds.saturating_add(1);
            if self.state.back_to_basket_timer_ds >= 50 {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_POST, off_side, owner_r);
                return Ok(());
            }
        } else {
            self.state.back_to_basket_timer_ds = 0;
        }

        let mut closely_guarded_violation_pending = false;
        if self.ruleset.clocks.closely_guarded_5sec_enabled && self.state.game_clock_running {
            let is_holding = matches!(
                self.state.players[owner_r as usize].footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
                    | DribbleStatus::Gathered
                    | DribbleStatus::AirborneWithBall
            );
            let mut closely_guarded = false;
            for p_pos in 0..5 {
                let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let defender = &self.state.players[usize::from(dr)];
                let dx = ox - defender.x_m;
                let dy = oy - defender.y_m;
                let distance = libm::hypot(dx, dy);
                let facing_cosine = if distance > 1.0e-6 {
                    (libm::cos(defender.facing_rad) * dx + libm::sin(defender.facing_rad) * dy)
                        / distance
                } else {
                    1.0
                };
                let defender_speed = libm::hypot(defender.vx_m_s, defender.vy_m_s);
                let defender_grounded = defender.z_m <= 0.02 && defender.vz_m_s <= 0.0;
                let vertical_contest_airborne = defender.action_state
                    == PlayerActionState::ContestJump
                    && (defender.z_m > 0.02 || defender.vz_m_s > 0.05)
                    && defender_speed <= 0.75;
                let active_legal_guard = fiba_active_legal_guarding_position(
                    defender.lgp_established_tick.is_some(),
                    defender_speed,
                    facing_cosine,
                    defender_grounded,
                    vertical_contest_airborne,
                );
                closely_guarded |= fiba_closely_guarded(
                    self.state.players[usize::from(owner_r)]
                        .footwork
                        .dribble_status,
                    distance,
                    active_legal_guard,
                );
            }
            let (next_timer, violation) = advance_fiba_closely_guarded_timer(
                self.state.closely_guarded_timer_ds,
                is_holding && closely_guarded,
            );
            self.state.closely_guarded_timer_ds = next_timer;
            closely_guarded_violation_pending = violation;
        } else {
            self.state.closely_guarded_timer_ds = 0;
        }

        // FIBA Art. 27: 满 50ds（5.0s）严密防守违例仅对本拍开始前已处于空中或投篮前摇的持球人豁免；
        // 地面持球人不可在满 50ds 当拍通过新起跳/传球/运球覆盖已成立的 5 秒违例。
        let pre_action_airborne_or_shooting = self.state.players[usize::from(owner_r)]
            .footwork
            .dribble_status
            == DribbleStatus::AirborneWithBall
            || self.player_has_pending_shot(owner_r);
        if closely_guarded_violation_pending && !pre_action_airborne_or_shooting {
            self.trigger_turnover_stoppage(RuleCode::VIO_5S_CLOSELY_GUARDED, off_side, owner_r);
            return Ok(());
        }

        // Stage 4: L3 Motor 持球动作提交（投篮起跳/释放、传球发起、突破/背打步法，与 L2 规则闭环）
        self.commit_ball_handler_action(off_idx, def_idx, owner_slot, owner_r, attack_dir)?;
        if !self.screen_has_live_handler(off_idx, usize::from(owner_slot) % 5) {
            self.revoke_onball_screen(off_idx, usize::from(owner_slot) % 5);
        }
        if closely_guarded_violation_pending {
            let shooter_winding_up = self.player_has_pending_shot(owner_r);
            let shot_started = self.state.ball.shot_ctx.as_ref().is_some_and(|shot| {
                shot.shooter_roster_idx == owner_r && shot.release_tick == self.state.sim_tick
            });
            let dribble_started = self.state.players[usize::from(owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Dribbling
                || matches!(
                    self.state.players[usize::from(owner_r)].action_state,
                    PlayerActionState::Drive | PlayerActionState::Dribble
                );
            let possession_still_unacted = self.state.game_phase == GamePhase::LiveBall
                && self.state.ball.owner_slot == Some(owner_slot)
                && !shooter_winding_up
                && !shot_started
                && !dribble_started;
            if possession_still_unacted {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_CLOSELY_GUARDED, off_side, owner_r);
                return Ok(());
            }
            self.state.closely_guarded_timer_ds = 0;
        }
        self.check_paint_clocks(off_side);

        Ok(())
    }

    fn step_player_kinematics_and_ccd(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Result<ContactPairs, RngBudgetExceeded> {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let owner_slot_opt = self.state.ball.owner_slot;
        let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
        let receiver_pos = self
            .state
            .ball
            .pass_ctx
            .filter(|pass| {
                pass.target_slot.team_index() == off_idx && pass.target_slot != pass.passer_slot
            })
            .map(|pass| pass.target_slot.lineup_pos());
        let handler_pos_opt = owner_slot_opt.map(|slot| usize::from(slot) % 5);
        let handler_pos_idx = handler_pos_opt.or(receiver_pos).unwrap_or(0);
        let in_frontcourt = self.state.ball_in_frontcourt;

        let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
        let (handler_xy, handler_is_driving) = if handler_r != ROSTER_IDX_NONE {
            let hp = &self.state.players[handler_r as usize];
            (
                (hp.x_m, hp.y_m),
                owner_slot_opt.is_some()
                    && hp.action_state == PlayerActionState::Drive
                    && hp.action_timer_ds > 0,
            )
        } else {
            (ball_xy, false)
        };

        let mut off_xy = [(0.0_f64, 0.0_f64); 5];
        let mut off_active = [false; 5];
        let mut def_xy = [(0.0_f64, 0.0_f64); 5];
        for i in 0..5 {
            let or = self.state.team_states[off_idx].active_lineup_slots[i];
            if or != ROSTER_IDX_NONE {
                off_active[i] = true;
                off_xy[i] = (
                    self.state.players[or as usize].x_m,
                    self.state.players[or as usize].y_m,
                );
            }
            let dr = self.state.team_states[def_idx].active_lineup_slots[i];
            if dr != ROSTER_IDX_NONE {
                def_xy[i] = (
                    self.state.players[dr as usize].x_m,
                    self.state.players[dr as usize].y_m,
                );
            }
        }
        let handler_perim_ok = self
            .geom
            .dist_to_rim(handler_xy.0, handler_xy.1, attack_dir)
            > 3.6;

        let screens = self.resolve_kinematic_screens(&KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            handler_perim_ok,
            off_active: &off_active,
        });
        let active_ball_screen = screens.active_ball_screen;
        let offball_screens_buf = screens.offball_screens_buf;
        let offball_screen_count = screens.offball_screen_count;

        // 单一通道运动学计划：直接消费 PlayerHarness.motor（零双轨混合、零 OSH1）
        let plan_receiver_pos = receiver_pos.filter(|&rp| {
            let r_slot = off_idx * 5 + rp;
            let h = &self.player_harnesses[r_slot];
            !(h.motor.active
                && h.intent.kind == crate::engine::l3_cognition::harness::IntentKind::Relocate
                && h.intent.target_slot == r_slot as u8)
        });
        let _ = (plan_receiver_pos, handler_is_driving, receiver_pos, &off_xy);
        let kinematic_plans = self.compute_kinematic_plans(KinematicPlanContext { off_idx });

        let mut batch = self.build_ccd_actors(CcdBuildContext {
            off_idx,
            owner_slot_opt,
            ball_xy,
            rim_xy,
            plans: &kinematic_plans.plans,
        });

        // 记录接触力学前置阻尼前的真实相对接近速度，供真实 CCD 碰撞对保留原始冲击强度（0-alloc 栈数组）
        let mut pre_ccd_pos = [[0.0_f64; 2]; 10];
        let mut pre_ccd_vel = [[0.0_f64; 2]; 10];
        let mut pre_ccd_active = [false; 10];
        for a in &batch.actors[..batch.actor_count] {
            if a.slot < 10 {
                pre_ccd_pos[a.slot] = [a.x, a.y];
                pre_ccd_vel[a.slot] = [a.vx, a.vy];
                pre_ccd_active[a.slot] = true;
            }
        }
        let contact_pairs = self.run_ccd_on_actors(&mut batch.actors[..batch.actor_count]);
        for &(sa, sb) in contact_pairs.as_slice() {
            let (ia, ib) = (usize::from(sa), usize::from(sb));
            if ia < 10 && ib < 10 && ia / 5 != ib / 5 && pre_ccd_active[ia] && pre_ccd_active[ib] {
                let dx = pre_ccd_pos[ib][0] - pre_ccd_pos[ia][0];
                let dy = pre_ccd_pos[ib][1] - pre_ccd_pos[ia][1];
                let d = libm::hypot(dx, dy);
                if d > 1.0e-6 {
                    let rvx = pre_ccd_vel[ib][0] - pre_ccd_vel[ia][0];
                    let rvy = pre_ccd_vel[ib][1] - pre_ccd_vel[ia][1];
                    let closing = -((rvx * dx + rvy * dy) / d);
                    if closing > self.transient_contact_closing_m_s[ia] {
                        self.transient_contact_closing_m_s[ia] = closing;
                    }
                    if closing > self.transient_contact_closing_m_s[ib] {
                        self.transient_contact_closing_m_s[ib] = closing;
                    }
                }
            }
        }
        self.observe_screen_tick(
            off_idx,
            active_ball_screen,
            &offball_screens_buf[..offball_screen_count],
            contact_pairs.as_slice(),
            &off_xy,
            &def_xy,
        );
        self.sync_ball_with_owner();

        Ok(contact_pairs)
    }

    #[inline]
    pub(in crate::engine) fn is_owner_dribble_pressured(
        &self,
        owner_slot: u8,
        def_idx: usize,
        ox: f64,
        oy: f64,
    ) -> bool {
        self.state.slot_contact_timer_ds[usize::from(owner_slot)] > 0
            || self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(|&dr| dr != ROSTER_IDX_NONE)
                .any(|dr| {
                    let dp = &self.state.players[usize::from(dr)];
                    libm::hypot(dp.x_m - ox, dp.y_m - oy) <= 1.45
                })
    }

    // Sync ball with owner if held/dribbled with natural dribble bounce
    pub(in crate::engine) fn sync_ball_with_owner(&mut self) {
        if let Some(os) = self.state.ball.owner_slot {
            let team_idx = (os as usize) / 5;
            let r = self.state.team_states[team_idx].active_lineup_slots[(os as usize) % 5];
            if r != ROSTER_IDX_NONE {
                let pr = &self.state.players[r as usize];
                let in_shot_motion = pr.shot_windup_ticks > 0 || self.player_has_pending_shot(r);
                let z = if self.is_player_in_shot_ground_prep(r) {
                    1.30
                } else if in_shot_motion || pr.action_state == PlayerActionState::PumpFake {
                    let reach = self.teams[team_idx].players[usize::from(r) % 15]
                        .physical
                        .standing_reach_cm;
                    reach * 0.009
                } else if pr.footwork.dribble_status == DribbleStatus::Dribbling {
                    let spd = libm::hypot(pr.vx_m_s, pr.vy_m_s);
                    let under_pressure =
                        self.is_owner_dribble_pressured(os, 1 - team_idx, pr.x_m, pr.y_m);
                    let cadence = l1_physics::kinematics::dribble_bounce_cadence_ds(
                        pr.action_state,
                        spd,
                        under_pressure,
                    );
                    let phase = core::f64::consts::PI * f64::from(pr.dribble_cycle_ds.min(cadence))
                        / f64::from(cadence.max(1));
                    let (base_z, amp_z) =
                        if cadence <= l1_physics::kinematics::DRIBBLE_CADENCE_EXPLOSIVE_DS {
                            (0.14, 0.72)
                        } else if cadence >= l1_physics::kinematics::DRIBBLE_CADENCE_PROBE_DS {
                            (0.14, 0.90)
                        } else {
                            (0.14, 0.82)
                        };
                    base_z + amp_z * libm::sin(phase).abs()
                } else {
                    1.22
                };
                let is_live_dribble = pr.footwork.dribble_status == DribbleStatus::Dribbling
                    && !in_shot_motion
                    && pr.pump_fake_ticks == 0;
                let fwd_off = if is_live_dribble { 0.30 } else { 0.28 };
                let hand_sign = if pr.dribble_switch_ticks >= 2 {
                    0.0
                } else if pr.dribble_hand != 0 {
                    f64::from(pr.dribble_hand)
                } else {
                    f64::from(l1_physics::kinematics::dominant_dribble_hand(
                        self.teams[team_idx].players[usize::from(r) % 15]
                            .physical
                            .dominant_hand,
                    ))
                };
                let lat_off = if is_live_dribble {
                    0.24 * hand_sign
                } else {
                    0.0
                };
                let (cf, sf) = (libm::cos(pr.facing_rad), libm::sin(pr.facing_rad));
                let (bx, by) = self.geom.inbounds_nav_bounds(0.08).clamp(
                    pr.x_m + cf * fwd_off + sf * lat_off,
                    pr.y_m + sf * fwd_off - cf * lat_off,
                );
                self.state.ball.position_m = [bx, by, z + pr.z_m];
                self.state.ball.ball_state = if pr.footwork.dribble_status
                    == DribbleStatus::Dribbling
                    && !in_shot_motion
                    && pr.pump_fake_ticks == 0
                {
                    BallState::Dribble
                } else {
                    BallState::Held
                };
            }
        }
    }
}

struct LiveOwnerStepContext {
    off_side: CommandSide,
    off_idx: usize,
    def_idx: usize,
    owner_slot: u8,
    attack_dir: f64,
    previous_ball_state: BallState,
    previous_ball_z_m: f64,
}

#[allow(dead_code)]
pub(in crate::engine) fn nearest_visible_defender(
    visible_defenders: &[Option<(f64, f64)>; 5],
    target: (f64, f64),
    attack_dir: f64,
) -> (f64, f64) {
    visible_defenders
        .iter()
        .flatten()
        .copied()
        .min_by(|a, b| {
            let distance = |p: (f64, f64)| (p.0 - target.0).powi(2) + (p.1 - target.1).powi(2);
            distance(*a).total_cmp(&distance(*b))
        })
        .unwrap_or((target.0 + attack_dir, target.1))
}

#[cfg(test)]
mod dribble_movement_counts_tests {
    use super::{BallState, PlayerActionState, SimulationEngine};

    #[test]
    fn only_a_moving_dribble_counts_as_a_dribble() {
        // Held ball: the catch settle and the shot windup are not dribbles,
        // even when the player still moves or is in a drive gather.
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Catch
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Drive
        ));
        // A live dribble counts when the handler moves or drives, not when idle.
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            2.0,
            PlayerActionState::Idle
        ));
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Drive
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Idle
        ));
    }
}

#[cfg(test)]
mod transition_window_l2_tests {
    use super::*;
    use crate::model::VecSimSink;
    use crate::test_common as common;

    #[test]
    fn live_transition_sets_l2_rule_window_and_decrements_each_live_tick() {
        let spec = common::make_init_spec(42);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();

        // Dead-ball possession does not open live transition window
        engine.start_offensive_possession(0, false, false);
        assert_eq!(engine.state.transition_window_ds[0], 0);

        // Live-ball turnover/rebound transition opens L2 rule window
        engine.start_offensive_possession(0, false, true);
        assert_eq!(
            engine.state.transition_window_ds[0],
            LIVE_TRANSITION_WINDOW_DS
        );
        assert!(engine.state.transition_window_ds[0] > 0);

        // Put game into LiveBall backcourt possession and step 2 ticks
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 4000, Some(240));
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = false;
        let handler = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.players[usize::from(handler)].x_m = -8.0;
        engine.state.players[usize::from(handler)].y_m = 0.0;
        engine.state.ball.position_m = [-8.0, 0.0, 1.1];

        let before = engine.state.transition_window_ds[0];
        engine.step(&mut sink);
        assert_eq!(
            engine.state.transition_window_ds[0],
            before - 1,
            "live tick must decrement L2 transition_window_ds by 1"
        );
        engine.step(&mut sink);
        assert_eq!(
            engine.state.transition_window_ds[0],
            before - 2,
            "subsequent live tick must continue decrementing transition_window_ds"
        );
    }
}
