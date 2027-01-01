//! Declarative tactical configuration domain and compact compiled runtime forms.
//!
//! TOML-facing specs may use stable identifiers; compiled forms resolve those
//! identifiers to numeric indexes before entering the simulation.
use serde::{Deserialize, Serialize};

use crate::commands::PlayId;
use crate::config_ir::{CompiledRotationScript, PredicateExpr, RoleDefExpr};

pub const MAX_ACTION_STEPS: usize = 6;
pub const MAX_STEP_PRIMITIVES: usize = 2;
pub const MAX_STEP_BRANCHES: usize = 3;
pub const ACTION_STEP_TERMINAL: u8 = u8::MAX;
pub const MAX_SPACING_ANCHORS: usize = 5;
pub const MAX_ACTIONS: usize = 32;

/// Public observations used as context operands in the shared `PredicateExpr`.
/// Keys 54 and 55 already represent height difference and shot clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum OffensiveContextMetric {
    ObservedPnrCoverage = 70,
    DefenderGapToShooterM = 71,
    HandlerDoubleTeamed = 72,
    MatchupSpeedDiff = 73,
    DefenseIsZone = 74,
    DefenseIsPressing = 75,
    PaintDefenderCount = 76,
}

impl OffensiveContextMetric {
    pub const FIRST_KEY: u16 = Self::ObservedPnrCoverage as u16;
    pub const LAST_KEY: u16 = Self::PaintDefenderCount as u16;
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SidePolicy {
    Strong,
    Weak,
    Mirror,
    Center,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SpacingAnchorSpec {
    pub dist_rim_m: f64,
    pub angle_rad: f64,
    pub side_policy: SidePolicy,
    pub float_radius_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpacingTopologySpec {
    pub topology_id: String,
    pub anchors: [SpacingAnchorSpec; MAX_SPACING_ANCHORS],
    pub slot_role_prefs: [String; MAX_SPACING_ANCHORS],
    pub drift_gain: f32,
    pub lift_gain: f32,
    pub fill_behind_gain: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScreenDirection {
    TowardMiddle,
    TowardBaseline,
    Rejectable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OffBallScreenStyle {
    PinDown,
    Flare,
    BackScreen,
    CrossScreen,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoopPrimitiveSpec {
    BallScreen {
        handler: String,
        screener: String,
        side: ScreenDirection,
        roll_bias: f32,
        pop_bias: f32,
        angle_bias_rad: f32,
    },
    Dho {
        handler: String,
        receiver: String,
        fake_keep: bool,
    },
    OffBallScreen {
        screener: String,
        beneficiary: String,
        style: OffBallScreenStyle,
    },
    GhostSlip {
        actor: String,
        beneficiary: String,
        pop_bias: f32,
    },
    PostSeal {
        actor: String,
        target: String,
    },
    InboundClear {
        inbounder: String,
        primary_receiver: String,
        safety_receiver: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepAdvanceCond {
    ScreenPlanted { timeout_ds: u16 },
    ScreenContact { timeout_ds: u16 },
    PassCompleted { role: String, timeout_ds: u16 },
    DhoHandoff { timeout_ds: u16 },
    TimeoutDs { ds: u16 },
    AdvantageCreated { timeout_ds: u16 },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BranchCondition {
    DefenseSwitch,
    DefenseDrop,
    DefenseBlitz,
    DefenseZone,
    DeniedOrStall,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionBranchSpec {
    pub when: BranchCondition,
    pub next_step: u8,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompiledActionBranch {
    pub when: BranchCondition,
    pub next_step: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionStepSpec {
    pub advance_on: StepAdvanceCond,
    pub primitives: Vec<CoopPrimitiveSpec>,
    #[serde(default)]
    pub next_step: Option<u8>,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub branches: Vec<ActionBranchSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionTriggerSpec {
    pub action_id: String,
    pub min_shot_clock_ds: u16,
    pub steps: Vec<ActionStepSpec>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct OffensiveUtilityBias {
    pub pullup_3_bias: f32,
    pub downhill_drive_bias: f32,
    pub short_roll_pass_bias: f32,
    pub pop_out_bias: f32,
    pub post_punish_bias: f32,
    pub weakside_cut_bias: f32,
    pub swing_reset_bias: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OffensiveReadRuleSpec {
    pub predicates: Vec<PredicateExpr>,
    pub utility_biases: OffensiveUtilityBias,
    pub chain_action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OffensiveReadRuleSetSpec {
    pub read_rule_set_id: String,
    pub rules: Vec<OffensiveReadRuleSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MatchupHuntSpec {
    pub target_opp_predicates: Vec<PredicateExpr>,
    pub prefer_ball_screen_with_hunted_matchup: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GameSituation {
    RegularHalfcourt,
    EarlyTransition,
    Ato,
    Blob,
    Slob,
    Clutch,
    VsZone,
    VsFullCourtPress,
}

impl GameSituation {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn try_from_u8(value: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match value {
            0 => Ok(Self::RegularHalfcourt),
            1 => Ok(Self::EarlyTransition),
            2 => Ok(Self::Ato),
            3 => Ok(Self::Blob),
            4 => Ok(Self::Slob),
            5 => Ok(Self::Clutch),
            6 => Ok(Self::VsZone),
            7 => Ok(Self::VsFullCourtPress),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "GameSituation",
                value: u32::from(value),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TempoProfile {
    pub early_offense_threshold_ds: u16,
    pub crash_offensive_rebounders: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SituationalProfileSpec {
    pub situation: GameSituation,
    pub spacing_id: String,
    pub action_weights: Vec<(String, f32)>,
    pub read_rule_set_id: String,
    pub matchup_hunt: Option<MatchupHuntSpec>,
    pub tempo_profile: TempoProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DefenseSituationalOverrideSpec {
    pub situation: GameSituation,
    pub defense_gameplan_id: String,
    pub opponent_predicates: Vec<PredicateExpr>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamGameplanSpec {
    pub team_id: String,
    pub role_defs: Vec<(String, RoleDefExpr)>,
    pub situational_profiles: Vec<SituationalProfileSpec>,
    pub defense_gameplan_id: String,
    pub defense_situational_overrides: Vec<DefenseSituationalOverrideSpec>,
    pub rotation_script: CompiledRotationScript,
}

/// Numeric references and fixed-capacity action layout used after config compilation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledSpacingAnchor {
    pub dist_rim_m: f32,
    pub angle_rad: f32,
    pub side_policy: SidePolicy,
    pub float_radius_m: f32,
    pub role_id: u16,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledSpacingTopology {
    pub topology_id: u16,
    pub anchors: [CompiledSpacingAnchor; MAX_SPACING_ANCHORS],
    pub drift_gain: f32,
    pub lift_gain: f32,
    pub fill_behind_gain: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledActionStep {
    pub primitive_count: u8,
    pub primitives: [Option<CompiledCoopPrimitive>; MAX_STEP_PRIMITIVES],
    pub advance_on: CompiledStepAdvanceCond,
    pub default_next: u8,
    pub branch_count: u8,
    pub branches: [Option<CompiledActionBranch>; MAX_STEP_BRANCHES],
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompiledCoopPrimitive {
    BallScreen {
        handler_role: u16,
        screener_role: u16,
        side: ScreenDirection,
        roll_bias: f32,
        pop_bias: f32,
        angle_bias_rad: f32,
    },
    Dho {
        handler_role: u16,
        receiver_role: u16,
        fake_keep: bool,
    },
    OffBallScreen {
        screener_role: u16,
        beneficiary_role: u16,
        style: OffBallScreenStyle,
    },
    GhostSlip {
        actor_role: u16,
        beneficiary_role: u16,
        pop_bias: f32,
    },
    PostSeal {
        actor_role: u16,
        target_role: u16,
    },
    InboundClear {
        inbounder_role: u16,
        primary_receiver_role: u16,
        safety_receiver_role: u16,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompiledStepAdvanceCond {
    ScreenPlanted { timeout_ds: u16 },
    ScreenContact { timeout_ds: u16 },
    PassCompleted { role_id: u16, timeout_ds: u16 },
    DhoHandoff { timeout_ds: u16 },
    TimeoutDs { ds: u16 },
    AdvantageCreated { timeout_ds: u16 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledActionTrigger {
    pub name: PlayId,
    pub action_id: u16,
    pub min_shot_clock_ds: u16,
    pub step_count: u8,
    pub steps: [Option<CompiledActionStep>; MAX_ACTION_STEPS],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledOffensiveReadRule {
    pub predicates: Vec<PredicateExpr>,
    pub utility_biases: OffensiveUtilityBias,
    pub chain_action: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledOffensiveReadRuleSet {
    pub read_rule_set_id: u16,
    pub rules: Vec<CompiledOffensiveReadRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledTacticalCatalog {
    pub spacings: Vec<CompiledSpacingTopology>,
    pub actions: Vec<CompiledActionTrigger>,
    pub read_rule_sets: Vec<CompiledOffensiveReadRuleSet>,
    pub team_gameplans: Vec<CompiledTeamGameplan>,
    pub role_names: Vec<String>,
}

impl CompiledTacticalCatalog {
    pub fn action_by_name(&self, name: PlayId) -> Option<&CompiledActionTrigger> {
        self.actions.iter().find(|action| action.name == name)
    }

    pub fn action(&self, id: u16) -> Option<&CompiledActionTrigger> {
        self.actions.iter().find(|action| action.action_id == id)
    }

    pub fn spacing(&self, id: u16) -> Option<&CompiledSpacingTopology> {
        self.spacings
            .iter()
            .find(|spacing| spacing.topology_id == id)
    }

    pub fn read_rule_set(&self, id: u16) -> Option<&CompiledOffensiveReadRuleSet> {
        self.read_rule_sets
            .iter()
            .find(|rules| rules.read_rule_set_id == id)
    }

    /// Validate every cross-reference and fixed-capacity invariant before the
    /// catalog can drive live simulation or be used as a snapshot identity.
    pub fn validate(&self) -> Result<(), crate::canonical_le_bytes::DecodeError> {
        use crate::canonical_le_bytes::DecodeError;
        let err = |field: &'static str| Err(DecodeError::InvalidFieldValue { field });
        let roles = self.role_names.len();
        let spacings = self.spacings.len();
        let actions = self.actions.len();
        if actions > MAX_ACTIONS {
            return err("CompiledTacticalCatalog.action_count");
        }
        let reads = self.read_rule_sets.len();

        for (i, spacing) in self.spacings.iter().enumerate() {
            if !spacing.drift_gain.is_finite()
                || !spacing.lift_gain.is_finite()
                || !spacing.fill_behind_gain.is_finite()
            {
                return err("CompiledTacticalCatalog.spacing_gain");
            }
            for anchor in spacing.anchors {
                if !anchor.dist_rim_m.is_finite()
                    || anchor.dist_rim_m < 0.0
                    || !anchor.angle_rad.is_finite()
                    || !anchor.float_radius_m.is_finite()
                    || anchor.float_radius_m < 0.0
                    || usize::from(anchor.role_id) >= roles
                {
                    return err("CompiledTacticalCatalog.spacing_anchor");
                }
            }
            if self.spacings[..i]
                .iter()
                .any(|other| other.topology_id == spacing.topology_id)
            {
                return err("CompiledTacticalCatalog.spacing_id");
            }
        }

        for (i, action) in self.actions.iter().enumerate() {
            if action.name.as_str().is_empty()
                || self.actions[..i]
                    .iter()
                    .any(|other| other.action_id == action.action_id || other.name == action.name)
                || !(1..=MAX_ACTION_STEPS as u8).contains(&action.step_count)
            {
                return err("CompiledTacticalCatalog.action_identity");
            }
            for (step_idx, step) in action.steps.iter().enumerate() {
                let expected = (step_idx as u8) < action.step_count;
                let Some(step) = step else {
                    if expected {
                        return err("CompiledTacticalCatalog.action_step");
                    }
                    continue;
                };
                if !expected
                    || !(1..=MAX_STEP_PRIMITIVES as u8).contains(&step.primitive_count)
                    || usize::from(step.branch_count) > MAX_STEP_BRANCHES
                {
                    return err("CompiledTacticalCatalog.action_step");
                }
                let idx_u8 = step_idx as u8;
                let valid_target = |target: u8| {
                    target == ACTION_STEP_TERMINAL || (target > idx_u8 && target < action.step_count)
                };
                if !valid_target(step.default_next) {
                    return err("CompiledTacticalCatalog.action_step_next");
                }
                for (b_idx, branch) in step.branches.iter().enumerate() {
                    let b_expected = (b_idx as u8) < step.branch_count;
                    let Some(branch) = branch else {
                        if b_expected {
                            return err("CompiledTacticalCatalog.action_branch");
                        }
                        continue;
                    };
                    if !b_expected
                        || !valid_target(branch.next_step)
                        || step.branches[..b_idx]
                            .iter()
                            .flatten()
                            .any(|prev| prev.when == branch.when)
                    {
                        return err("CompiledTacticalCatalog.action_branch");
                    }
                }
                for (prim_idx, primitive) in step.primitives.iter().enumerate() {
                    let expected = (prim_idx as u8) < step.primitive_count;
                    let Some(primitive) = primitive else {
                        if expected {
                            return err("CompiledTacticalCatalog.action_primitive");
                        }
                        continue;
                    };
                    if !expected {
                        return err("CompiledTacticalCatalog.action_primitive");
                    }
                    let valid = match primitive {
                        CompiledCoopPrimitive::BallScreen {
                            handler_role,
                            screener_role,
                            roll_bias,
                            pop_bias,
                            angle_bias_rad,
                            ..
                        } => {
                            usize::from(*handler_role) < roles
                                && usize::from(*screener_role) < roles
                                && roll_bias.is_finite()
                                && pop_bias.is_finite()
                                && angle_bias_rad.is_finite()
                        }
                        CompiledCoopPrimitive::Dho {
                            handler_role,
                            receiver_role,
                            ..
                        } => {
                            usize::from(*handler_role) < roles
                                && usize::from(*receiver_role) < roles
                        }
                        CompiledCoopPrimitive::OffBallScreen {
                            screener_role,
                            beneficiary_role,
                            ..
                        } => {
                            usize::from(*screener_role) < roles
                                && usize::from(*beneficiary_role) < roles
                        }
                        CompiledCoopPrimitive::GhostSlip {
                            actor_role,
                            beneficiary_role,
                            pop_bias,
                        } => {
                            usize::from(*actor_role) < roles
                                && usize::from(*beneficiary_role) < roles
                                && pop_bias.is_finite()
                        }
                        CompiledCoopPrimitive::PostSeal {
                            actor_role,
                            target_role,
                        } => usize::from(*actor_role) < roles && usize::from(*target_role) < roles,
                        CompiledCoopPrimitive::InboundClear {
                            inbounder_role,
                            primary_receiver_role,
                            safety_receiver_role,
                        } => {
                            usize::from(*inbounder_role) < roles
                                && usize::from(*primary_receiver_role) < roles
                                && usize::from(*safety_receiver_role) < roles
                        }
                    };
                    if !valid {
                        return err("CompiledTacticalCatalog.action_primitive");
                    }
                }
                if let CompiledStepAdvanceCond::PassCompleted { role_id, .. } = step.advance_on {
                    if usize::from(role_id) >= roles {
                        return err("CompiledTacticalCatalog.action_advance");
                    }
                }
            }
        }

        for (i, set) in self.read_rule_sets.iter().enumerate() {
            if self.read_rule_sets[..i]
                .iter()
                .any(|other| other.read_rule_set_id == set.read_rule_set_id)
            {
                return err("CompiledTacticalCatalog.read_rule_set_id");
            }
            for rule in &set.rules {
                if rule.predicates.is_empty()
                    || rule
                        .predicates
                        .iter()
                        .any(|p| p.depth() > crate::config_ir::PredicateExpr::MAX_DEPTH)
                {
                    return err("CompiledTacticalCatalog.read_rule_predicate");
                }
                let b = rule.utility_biases;
                if [
                    b.pullup_3_bias,
                    b.downhill_drive_bias,
                    b.short_roll_pass_bias,
                    b.pop_out_bias,
                    b.post_punish_bias,
                    b.weakside_cut_bias,
                    b.swing_reset_bias,
                ]
                .iter()
                .any(|v| !v.is_finite())
                {
                    return err("CompiledTacticalCatalog.read_rule_bias");
                }
                if rule
                    .chain_action
                    .is_some_and(|id| usize::from(id) >= actions)
                {
                    return err("CompiledTacticalCatalog.read_rule_chain");
                }
            }
        }

        for (i, team) in self.team_gameplans.iter().enumerate() {
            if self.team_gameplans[..i]
                .iter()
                .any(|other| other.team_id == team.team_id)
                || usize::from(team.team_id) >= self.team_gameplans.len()
            {
                return err("CompiledTacticalCatalog.team_gameplan");
            }
            for (role_id, expr) in &team.role_defs {
                if usize::from(*role_id) >= roles
                    || expr.depth() > crate::config_ir::PredicateExpr::MAX_DEPTH
                {
                    return err("CompiledTacticalCatalog.team_role_defs");
                }
            }
            let mut seen_situations = Vec::new();
            for profile in &team.situational_profiles {
                if seen_situations.contains(&profile.situation)
                    || usize::from(profile.spacing_id) >= spacings
                    || usize::from(profile.read_rule_set_id) >= reads
                    || profile.action_weights.is_empty()
                    || profile
                        .action_weights
                        .iter()
                        .any(|(id, w)| usize::from(*id) >= actions || !w.is_finite() || *w < 0.0)
                    || !profile.action_weights.iter().any(|(_, w)| *w > 0.0)
                    || profile.tempo_profile.crash_offensive_rebounders > 5
                {
                    return err("CompiledTacticalCatalog.situational_profile");
                }
                seen_situations.push(profile.situation);
                if profile.matchup_hunt.as_ref().is_some_and(|hunt| {
                    hunt.target_opp_predicates.is_empty()
                        || hunt
                            .target_opp_predicates
                            .iter()
                            .any(|p| p.depth() > crate::config_ir::PredicateExpr::MAX_DEPTH)
                }) {
                    return err("CompiledTacticalCatalog.matchup_hunt");
                }
            }
            if !seen_situations.contains(&GameSituation::RegularHalfcourt) {
                return err("CompiledTacticalCatalog.team_situations");
            }
            for override_spec in &team.defense_situational_overrides {
                if override_spec
                    .opponent_predicates
                    .iter()
                    .any(|p| p.depth() > crate::config_ir::PredicateExpr::MAX_DEPTH)
                {
                    return err("CompiledTacticalCatalog.defense_override");
                }
            }
            if team.rotation_script.stints.len() > 32
                || team.rotation_script.stints.iter().any(|stint| {
                    stint.start_game_clock_ds < stint.end_game_clock_ds
                        || stint.target_lineup_ranks.iter().any(|&r| r >= 15)
                })
            {
                return err("CompiledTacticalCatalog.rotation_script");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledDefenseSituationalOverride {
    pub situation: GameSituation,
    pub defense_gameplan_id: u16,
    pub opponent_predicates: Vec<PredicateExpr>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledTeamGameplan {
    pub team_id: u16,
    pub role_defs: Vec<(u16, PredicateExpr)>,
    pub situational_profiles: Vec<CompiledSituationalProfile>,
    pub defense_gameplan_id: u16,
    pub defense_situational_overrides: Vec<CompiledDefenseSituationalOverride>,
    pub rotation_script: CompiledRotationScript,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledSituationalProfile {
    pub situation: GameSituation,
    pub spacing_id: u16,
    pub action_weights: Vec<(u16, f32)>,
    pub read_rule_set_id: u16,
    pub matchup_hunt: Option<MatchupHuntSpec>,
    pub tempo_profile: TempoProfile,
}

/// Fixed-size L4 route result. IDs are indexes into the compiled catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveTacticalContext {
    pub spacing_id: u16,
    pub action_id: u16,
    pub read_rule_set_id: u16,
    pub situation: GameSituation,
    /// Bound team role id for each offensive court slot (0..5).
    pub role_bindings: [u16; MAX_SPACING_ANCHORS],
}

impl Default for ActiveTacticalContext {
    fn default() -> Self {
        Self {
            spacing_id: 0,
            action_id: 0,
            read_rule_set_id: 0,
            situation: GameSituation::RegularHalfcourt,
            role_bindings: [u16::MAX; MAX_SPACING_ANCHORS],
        }
    }
}

/// Select a catalog profile without allocating or inspecting private defensive state.
pub fn route_tactical_context(
    catalog: &CompiledTacticalCatalog,
    team_id: u16,
    situation: GameSituation,
) -> Option<ActiveTacticalContext> {
    let team = catalog
        .team_gameplans
        .iter()
        .find(|team| team.team_id == team_id)?;
    let profile = team
        .situational_profiles
        .iter()
        .find(|profile| profile.situation == situation)
        .or_else(|| {
            team.situational_profiles
                .iter()
                .find(|profile| profile.situation == GameSituation::RegularHalfcourt)
        })?;
    let action_id = profile
        .action_weights
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| *id)?;
    Some(ActiveTacticalContext {
        spacing_id: profile.spacing_id,
        action_id,
        read_rule_set_id: profile.read_rule_set_id,
        situation: profile.situation,
        role_bindings: [u16::MAX; MAX_SPACING_ANCHORS],
    })
}

pub fn validate_spacing(spec: &SpacingTopologySpec) -> Result<(), &'static str> {
    if spec.topology_id.is_empty()
        || !spec.drift_gain.is_finite()
        || !spec.lift_gain.is_finite()
        || !spec.fill_behind_gain.is_finite()
    {
        return Err("invalid spacing topology id or flow gain");
    }
    for anchor in spec.anchors {
        if !anchor.dist_rim_m.is_finite()
            || anchor.dist_rim_m < 0.0
            || !anchor.angle_rad.is_finite()
            || !anchor.float_radius_m.is_finite()
            || anchor.float_radius_m < 0.0
        {
            return Err("invalid spacing anchor geometry");
        }
    }
    if spec.slot_role_prefs.iter().any(String::is_empty) {
        return Err("spacing role preference cannot be empty");
    }
    Ok(())
}

pub fn validate_action(spec: &ActionTriggerSpec) -> Result<(), &'static str> {
    if spec.action_id.is_empty() || spec.steps.is_empty() || spec.steps.len() > MAX_ACTION_STEPS {
        return Err("action must have an id and 1..=6 steps");
    }
    let step_count = spec.steps.len() as u8;
    for (step_idx, step) in spec.steps.iter().enumerate() {
        let idx_u8 = step_idx as u8;
        if step.primitives.is_empty() || step.primitives.len() > MAX_STEP_PRIMITIVES {
            return Err("each action step must have 1..=2 primitives");
        }
        if step.terminal && step.next_step.is_some() {
            return Err("terminal step cannot also specify next_step");
        }
        if let Some(next) = step.next_step {
            if next != ACTION_STEP_TERMINAL && (next <= idx_u8 || next >= step_count) {
                return Err("action step next_step must be strictly forward within step_count");
            }
        }
        if step.branches.len() > MAX_STEP_BRANCHES {
            return Err("each action step can have at most 3 branches");
        }
        for (b_idx, branch) in step.branches.iter().enumerate() {
            if branch.next_step != ACTION_STEP_TERMINAL
                && (branch.next_step <= idx_u8 || branch.next_step >= step_count)
            {
                return Err("action branch next_step must be strictly forward within step_count");
            }
            if step.branches[..b_idx].iter().any(|prev| prev.when == branch.when) {
                return Err("duplicate branch condition in action step");
            }
        }
    }
    Ok(())
}

pub fn validate_read_rules(spec: &OffensiveReadRuleSetSpec) -> Result<(), &'static str> {
    if spec.read_rule_set_id.is_empty() {
        return Err("read rule set id cannot be empty");
    }
    for rule in &spec.rules {
        if rule.predicates.is_empty() || rule.predicates.iter().any(|p| p.depth() > 4) {
            return Err("read rules require predicates of depth <= 4");
        }
        let b = rule.utility_biases;
        if [
            b.pullup_3_bias,
            b.downhill_drive_bias,
            b.short_roll_pass_bias,
            b.pop_out_bias,
            b.post_punish_bias,
            b.weakside_cut_bias,
            b.swing_reset_bias,
        ]
        .iter()
        .any(|x| !x.is_finite())
        {
            return Err("read utility bias must be finite");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_capacity_validation_matches_runtime_limits() {
        let action = ActionTriggerSpec {
            action_id: "a".into(),
            min_shot_clock_ds: 0,
            steps: vec![ActionStepSpec {
                advance_on: StepAdvanceCond::DhoHandoff { timeout_ds: 10 },
                primitives: vec![
                    CoopPrimitiveSpec::Dho {
                        handler: "hub".into(),
                        receiver: "shooter".into(),
                        fake_keep: false
                    };
                    3
                ],
                next_step: None,
                terminal: false,
                branches: Vec::new(),
            }],
        };
        assert_eq!(
            validate_action(&action),
            Err("each action step must have 1..=2 primitives")
        );
    }
}
