use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hoops_core::*;
use serde::Deserialize;

use crate::compiler::{
    compile_defense, compile_playbook, compile_playbook_graph, compile_team,
    compile_team_defense_strategy, validate_badges, validate_ruleset, validate_tunables,
    validate_tunables_with_registry,
};
use crate::error::ConfigError;
use crate::hasher::{compute_config_hashes, ConfigHashInputs};
use crate::registry::ParamRegistryFile;

#[derive(Debug, Deserialize)]
pub struct BadgesFile {
    pub badges: Vec<BadgeDef>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum RawMetricKey {
    Id(u16),
    Name(String),
}

#[derive(Debug, Deserialize)]
pub struct RawSlotWeights {
    pub role_slot: u8,
    pub terms: Vec<(RawMetricKey, f64)>,
}

#[derive(Debug, Deserialize)]
pub struct RawAnchorPos {
    pub anchor_kind: u8,
    pub side_tag: u8,
    pub dx_m: f64,
    pub dy_m: f64,
}

#[derive(Debug, Deserialize)]
pub struct RawPlayPhase {
    pub base_epv: f64,
    pub max_duration_ds: u16,
    pub exit_trigger_kind: u8,
    pub exit_target_role: u8,
    pub exit_fallback_ds: u16,
    pub actions: Vec<(u8, u8, u8, u8, f64, f64, f64)>,
}

#[derive(Debug, Deserialize)]
pub struct RawPlayActionV2 {
    pub action_kind: PlayActionKindV2,
    pub anchor_kind: u8,
    pub side_tag: u8,
    pub target_role: u8,
    pub dx_m: f64,
    pub dy_m: f64,
    pub tempo: f64,
    #[serde(default)]
    pub screen_angle_rad: f64,
    #[serde(default)]
    pub cut_kind: u8,
}

#[derive(Debug, Deserialize)]
pub struct RawPlayNodeV2 {
    pub node_id: u8,
    pub max_duration_ds: u16,
    #[serde(default)]
    pub fallback_node: Option<u8>,
    pub actions: Vec<RawPlayActionV2>,
}

#[derive(Debug, Deserialize)]
pub struct RawPlayGraphV2 {
    pub initial_node: u8,
    pub nodes: Vec<RawPlayNodeV2>,
    #[serde(default)]
    pub edges: Vec<CompiledPlayEdgeV2>,
}

#[derive(Debug, Deserialize)]
pub struct RawPlaybookFile {
    pub play_id: String,
    pub min_shot_clock_ds: u16,
    pub allow_mirror: bool,
    pub role_priority: Vec<u8>,
    pub slot_weights: Vec<RawSlotWeights>,
    pub initial_positions: Vec<RawAnchorPos>,
    pub phases: Vec<RawPlayPhase>,
    #[serde(default)]
    pub graph: Option<RawPlayGraphV2>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
pub enum RawPredicateExpr {
    All {
        items: Vec<RawPredicateExpr>,
    },
    Any {
        items: Vec<RawPredicateExpr>,
    },
    Not {
        inner: Box<RawPredicateExpr>,
    },
    Cmp {
        subject: u8,
        metric_key: RawMetricKey,
        op: u8,
        val: f64,
    },
}

#[derive(Debug, Deserialize)]
pub struct RawRoleDef {
    pub name: String,
    pub expr: RawPredicateExpr,
}

#[derive(Debug, Deserialize)]
pub struct RawPnrRule {
    pub rule_id: String,
    pub predicates: Vec<RawPredicateExpr>,
    pub coverage: PnrCoverageKind,
    pub on_ball_action: u8,
    pub help_rule: u8,
}

#[derive(Debug, Deserialize)]
pub struct RawAdaptationTrigger {
    pub watch_coverage: PnrCoverageKind,
    pub min_possessions: u16,
    pub prior_weight: f64,
    pub prior_ppp: f64,
    pub escalate_ppp_threshold: f64,
    pub deescalate_ppp_threshold: f64,
    pub revert_if_escalated_ppp_exceeds: f64,
    pub revert_min_possessions: u16,
    pub deescalate_min_possessions: u16,
    pub threat_absent_three_point_lt: u8,
    pub cooldown_possessions: u8,
    pub escalate_to_coverage: PnrCoverageKind,
}

#[derive(Debug, Deserialize)]
pub struct RawDefenseFile {
    pub gameplan_id: String,
    pub base_scheme: u8,
    pub switch_max_height_diff_cm: f64,
    pub help_shrink_level: u8,
    #[serde(default)]
    pub role_defs: Vec<RawRoleDef>,
    #[serde(default)]
    pub protect_roles: Vec<String>,
    pub hide_on_weakest_shooter: bool,
    pub pre_switch_enabled: bool,
    pub pre_switch_trigger_radius_m: f64,
    pub scram_switch_enabled: bool,
    pub peel_switch_enabled: bool,
    #[serde(default)]
    pub pnr_rules: Vec<RawPnrRule>,
    #[serde(default)]
    pub adaptation_triggers: Vec<RawAdaptationTrigger>,
}

#[derive(Debug, Deserialize, Default)]
pub struct RawRotationStint {
    pub quarter_mask: u8,
    pub start_game_clock_ds: u16,
    pub end_game_clock_ds: u16,
    pub target_lineup_ranks: Vec<u8>,
}

#[derive(Debug, Deserialize, Default)]
pub struct RawRotationScript {
    #[serde(default)]
    pub stints: Vec<RawRotationStint>,
}

#[derive(Debug, Deserialize)]
pub struct RawOpponentAdjustment {
    pub adjustment: OpponentAdjustmentV2,
    pub opponent_team_id: String,
    #[serde(default)]
    pub target: Option<u8>,
    #[serde(default = "one_f64")]
    pub strength: f64,
}

#[derive(Debug, Deserialize, Default)]
pub struct RawLineupConstraints {
    #[serde(default)]
    pub min_primary_creators: u8,
    #[serde(default)]
    pub min_spacers: u8,
    #[serde(default)]
    pub min_point_of_attack: u8,
    #[serde(default)]
    pub min_rim_protectors: u8,
    #[serde(default)]
    pub closing_five_small_ball_exempt: bool,
}

/// The identity domino rotation: every defensive slot keeps its own
/// assignment. Used as the default when a strategy omits `domino_rotation`,
/// because an all-zero array is not a valid permutation.
pub const IDENTITY_DOMINO_ROTATION: [u8; 5] = [0, 1, 2, 3, 4];

#[derive(Debug, Deserialize)]
pub struct RawDefenseStrategy {
    /// Domino rotation: defensive slot -> the slot it rotates into.
    #[serde(default = "default_domino_rotation")]
    pub domino_rotation: [u8; 5],
    #[serde(default)]
    pub opponent_adjustments: Vec<RawOpponentAdjustment>,
    #[serde(default)]
    pub lineup_constraints: RawLineupConstraints,
    /// Optional closing five, by team roster rank.
    #[serde(default)]
    pub closing_lineup_ranks: Option<[u8; 5]>,
    /// Pairs of roster ranks to stagger across substitutions.
    #[serde(default)]
    pub stagger_groups: Vec<[u8; 2]>,
    #[serde(default)]
    pub sideline_trap_enabled: bool,
    /// Offense/defense platoon pairs `[offense_rank, defense_rank]` by team
    /// roster rank, swapped by the upcoming possession side in the clutch.
    #[serde(default)]
    pub possession_platoons: Vec<[u8; 2]>,
}

fn default_domino_rotation() -> [u8; 5] {
    IDENTITY_DOMINO_ROTATION
}

impl Default for RawDefenseStrategy {
    fn default() -> Self {
        Self {
            domino_rotation: IDENTITY_DOMINO_ROTATION,
            opponent_adjustments: Vec::new(),
            lineup_constraints: RawLineupConstraints::default(),
            closing_lineup_ranks: None,
            stagger_groups: Vec::new(),
            sideline_trap_enabled: false,
            possession_platoons: Vec::new(),
        }
    }
}

fn one_f64() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
pub struct RawTeamTactics {
    pub pace: u8,
    pub transition_push: u8,
    pub default_spacing: u8,
    pub primary_handlers: Vec<u8>,
    pub play_weights: Vec<(String, f64)>,
    pub orb_crash_count: u8,
    pub defensive_gameplan_id: String,
    pub sag_off_3pt_threshold: u8,
    pub foul_up_three_policy: FoulUpThreePolicy,
    #[serde(default)]
    pub matchup_overrides: Vec<(u8, u8)>,
    pub full_court_press_clutch: bool,
    #[serde(default)]
    pub rotation_script: RawRotationScript,
    #[serde(default)]
    pub defense_strategy: Option<RawDefenseStrategy>,
}

#[derive(Debug, Deserialize)]
pub struct RawAttrs {
    pub values: Vec<u8>,
}

#[derive(Debug, Deserialize, Default)]
pub struct RawFunctionalProfileOverride {
    pub primary_creator: Option<f64>,
    pub secondary_handler: Option<f64>,
    pub spacer: Option<f64>,
    pub movement_shooter: Option<f64>,
    pub roll_finisher: Option<f64>,
    pub post_hub: Option<f64>,
    pub point_of_attack: Option<f64>,
    pub rim_protection: Option<f64>,
    pub switchability: Option<f64>,
    pub scores: Option<[f64; 9]>,
    pub guard_tiers: Option<[bool; 5]>,
}

#[derive(Debug, Deserialize)]
pub struct RawPlayer {
    pub player_id: String,
    pub display_name: String,
    pub jersey_number_code: u8,
    #[serde(default)]
    pub badges: Vec<String>,
    pub physical: PhysicalProfile,
    pub tendencies: PlayerTendencies,
    pub attributes: RawAttrs,
    #[serde(default)]
    pub functional_profile_override: Option<RawFunctionalProfileOverride>,
}

#[derive(Debug, Deserialize)]
pub struct RawTeamFile {
    pub team_id: String,
    pub tactics: RawTeamTactics,
    pub players: Vec<RawPlayer>,
}

#[derive(Debug, Clone)]
pub struct ConfigBundle {
    pub nba_ruleset: RuleSet,
    pub fiba_ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub badges: Vec<BadgeDef>,
    pub playbooks: Vec<CompiledPlaybook>,
    pub playbook_graphs: Vec<CompiledPlaybookGraphV2>,
    /// Per-team defense strategies, keyed by team id. The Home/Away slots are
    /// resolved when the match init spec is built.
    pub team_defense_strategies: BTreeMap<String, CompiledTeamDefenseStrategyV2>,
    pub defenses: Vec<CompiledDefenseGameplan>,
    pub teams: Vec<CompiledTeamSnapshot>,
    pub shot_kinematics: Option<ShotKinematicsConfigV1>,
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    let text = fs::read_to_string(path).map_err(|e| ConfigError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    toml::from_str(&text).map_err(|e| ConfigError::Toml {
        path: path.display().to_string(),
        source: e,
    })
}

fn sorted_toml_files(dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let entries = fs::read_dir(dir).map_err(|e| ConfigError::Io {
        path: dir.display().to_string(),
        source: e,
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let ent = entry.map_err(|e| ConfigError::Io {
            path: dir.display().to_string(),
            source: e,
        })?;
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) == Some("toml") {
            paths.push(p);
        }
    }
    paths.sort();
    Ok(paths)
}

impl ConfigBundle {
    pub fn load_from_dir(root: &Path) -> Result<Self, ConfigError> {
        let nba_ruleset: RuleSet = read_toml(&root.join("rules/nba.toml"))?;
        validate_ruleset(&nba_ruleset)?;
        let fiba_ruleset: RuleSet = read_toml(&root.join("rules/fiba.toml"))?;
        validate_ruleset(&fiba_ruleset)?;

        let mut tunables: EngineTunables = read_toml(&root.join("tunables/default_v1.toml"))?;
        validate_tunables(&tunables)?;
        // Revision 1 tunables carry no physics parameter arrays; upgrade so the
        // canonical payload and the engine always use the current revision.
        tunables.upgrade_wire_version();
        let registry_path = root.join("tunables/param_registry.toml");
        if registry_path.exists() {
            let registry: ParamRegistryFile = read_toml(&registry_path)?;
            validate_tunables_with_registry(&tunables, &registry)?;
        }

        let badges_file: BadgesFile = read_toml(&root.join("badges/default.toml"))?;
        let badge_map = validate_badges(&badges_file.badges)?;

        let mut playbooks = Vec::new();
        let mut playbook_graphs = Vec::new();
        for p in sorted_toml_files(&root.join("playbooks"))? {
            let mut raw: RawPlaybookFile = read_toml(&p)?;
            let play_id = PlayId::new(&raw.play_id)
                .map_err(|error| ConfigError::Validation(format!("invalid play_id: {error}")))?;
            if let Some(graph) = raw.graph.take() {
                playbook_graphs.push(compile_playbook_graph(play_id, graph)?);
            }
            playbooks.push(compile_playbook(raw)?);
        }
        playbooks.sort_by(|a, b| a.play_id.as_str().cmp(b.play_id.as_str()));
        playbook_graphs.sort_by(|a, b| a.play_id.as_str().cmp(b.play_id.as_str()));
        if playbooks.len() > 32 {
            return Err(ConfigError::Validation(format!(
                "playbook count {} exceeds maximum 32",
                playbooks.len()
            )));
        }

        let mut defenses = Vec::new();
        for p in sorted_toml_files(&root.join("defenses"))? {
            let raw: RawDefenseFile = read_toml(&p)?;
            defenses.push(compile_defense(raw)?);
        }
        defenses.sort_by(|a, b| a.gameplan_id.as_str().cmp(b.gameplan_id.as_str()));
        if defenses.len() > 24 {
            return Err(ConfigError::Validation(format!(
                "defense gameplan count {} exceeds maximum 24",
                defenses.len()
            )));
        }
        let mut distinct_rule_ids = std::collections::BTreeSet::new();
        for d in &defenses {
            for r in &d.pnr_rules {
                distinct_rule_ids.insert(r.rule_id.as_str());
            }
        }
        if distinct_rule_ids.len() > 256 {
            return Err(ConfigError::Validation(format!(
                "distinct PnrRuleId count {} exceeds maximum 256",
                distinct_rule_ids.len()
            )));
        }

        // Validate teams against the stricter NBA/FIBA roster limits? Use nba_ruleset (15) or slice for FIBA (12) on MatchInitSpec build
        let mut teams = Vec::new();
        let mut team_defense_strategies: BTreeMap<String, CompiledTeamDefenseStrategyV2> =
            BTreeMap::new();
        for p in sorted_toml_files(&root.join("teams"))? {
            let mut raw: RawTeamFile = read_toml(&p)?;
            if let Some(strategy) = raw.tactics.defense_strategy.take() {
                team_defense_strategies.insert(
                    raw.team_id.clone(),
                    compile_team_defense_strategy(strategy)?,
                );
            }
            teams.push(compile_team(
                raw,
                &nba_ruleset,
                &badge_map,
                &playbooks,
                &defenses,
            )?);
        }
        teams.sort_by(|a, b| a.team_id.cmp(&b.team_id));

        let sk_path = root.join("shot_kinematics.json");
        let shot_kinematics = if sk_path.exists() {
            let text = fs::read_to_string(&sk_path).map_err(|e| ConfigError::Io {
                path: sk_path.display().to_string(),
                source: e,
            })?;
            let cfg: ShotKinematicsConfigV1 =
                serde_json::from_str(&text).map_err(|e| ConfigError::Json {
                    path: sk_path.display().to_string(),
                    source: e,
                })?;
            cfg.validate()
                .map_err(|e| ConfigError::Validation(e.to_string()))?;
            Some(cfg)
        } else {
            None
        };

        Ok(Self {
            nba_ruleset,
            fiba_ruleset,
            tunables,
            badges: badges_file.badges,
            playbooks,
            playbook_graphs,
            team_defense_strategies,
            defenses,
            teams,
            shot_kinematics,
        })
    }

    pub fn build_match_init_spec(
        &self,
        rule_id: &str,
        home_team_id: &str,
        away_team_id: &str,
        seed: u64,
        state_hash_mode: StateHashMode,
    ) -> Result<MatchInitSpecV2, ConfigError> {
        let ruleset = match rule_id {
            "nba" | "nba_2023_24" => self.nba_ruleset.clone(),
            "fiba" | "fiba_2024" => self.fiba_ruleset.clone(),
            other => {
                return Err(ConfigError::UnknownRef {
                    kind: "ruleset",
                    id: other.to_owned(),
                })
            }
        };

        let mut home_team = self
            .teams
            .iter()
            .find(|t| t.team_id == home_team_id)
            .cloned()
            .ok_or_else(|| ConfigError::UnknownRef {
                kind: "team",
                id: home_team_id.to_owned(),
            })?;
        let mut away_team = self
            .teams
            .iter()
            .find(|t| t.team_id == away_team_id)
            .cloned()
            .ok_or_else(|| ConfigError::UnknownRef {
                kind: "team",
                id: away_team_id.to_owned(),
            })?;

        let max_p = ruleset.roster.max_team_players as usize;
        if home_team.players.len() > max_p {
            home_team.players.truncate(max_p);
        }
        if away_team.players.len() > max_p {
            away_team.players.truncate(max_p);
        }

        // The per-team defense strategies travel in the DEF2 suffix; only the
        // teams that actually play in this match carry one.
        let home_strategy = self.team_defense_strategies.get(home_team_id).cloned();
        let away_strategy = self.team_defense_strategies.get(away_team_id).cloned();
        let defense_strategy = if home_strategy.is_none() && away_strategy.is_none() {
            None
        } else {
            Some(CompiledDefenseStrategyV2 {
                teams: [home_strategy, away_strategy],
            })
        };

        let config_hashes = compute_config_hashes(ConfigHashInputs {
            ruleset: &ruleset,
            tunables: &self.tunables,
            playbooks: &self.playbooks,
            playbook_graphs: &self.playbook_graphs,
            defenses: &self.defenses,
            badges: &self.badges,
            home_team: &home_team,
            away_team: &away_team,
            defense_strategy: defense_strategy.as_ref(),
            shot_kinematics: self.shot_kinematics.as_ref(),
        });

        let spec = MatchInitSpecV2 {
            schema_version: 2,
            engine_semver: env!("CARGO_PKG_VERSION").to_owned(),
            engine_git_sha: "workspace-v1".to_owned(),
            rustc_version_sha256: sha256_bytes(b"rustc-1.99.0-stable"),
            engine_wasm_sha256: [0u8; 32],
            cargo_lock_sha256: [0u8; 32],
            seed,
            canonical_team_id_override: None,
            intentional_foul_policy: IntentionalFoulPolicy::Auto,
            config_hashes,
            ruleset,
            tunables: self.tunables.clone(),
            playbooks: self.playbooks.clone(),
            defenses: self.defenses.clone(),
            badges: self.badges.clone(),
            home_team,
            away_team,
            state_hash_mode,
            playbook_graphs: self.playbook_graphs.clone(),
            defense_strategy,
            shot_kinematics: self.shot_kinematics,
        };

        let size = spec.to_canonical_le_bytes().len();
        if size > MAX_INIT_SPEC_BYTES {
            return Err(ConfigError::InitSpecTooLarge {
                bytes: size,
                limit: MAX_INIT_SPEC_BYTES,
            });
        }

        Ok(spec)
    }

    /// Canonical production match init spec builder.
    ///
    /// Wraps [`Self::build_match_init_spec`] and guarantees that `shot_kinematics`
    /// is populated (defaulting to [`ShotKinematicsConfigV1::default`] when
    /// `shot_kinematics.json` is absent) so CLI, server, calibration, and slice
    /// export all share the exact same production physics and config hashes.
    pub fn build_production_match_init_spec(
        &self,
        rule_id: &str,
        home_team_id: &str,
        away_team_id: &str,
        seed: u64,
        state_hash_mode: StateHashMode,
    ) -> Result<MatchInitSpecV2, ConfigError> {
        let mut spec =
            self.build_match_init_spec(rule_id, home_team_id, away_team_id, seed, state_hash_mode)?;
        ensure_production_shot_kinematics(&mut spec)?;
        Ok(spec)
    }
}

/// Ensures `spec.shot_kinematics` is populated for production simulation and keeps
/// `spec.config_hashes` and `MAX_INIT_SPEC_BYTES` consistent with the populated extension.
pub fn ensure_production_shot_kinematics(spec: &mut MatchInitSpecV2) -> Result<(), ConfigError> {
    if spec.shot_kinematics.is_none() {
        spec.shot_kinematics
            .get_or_insert_with(ShotKinematicsConfigV1::default);
        spec.config_hashes = compute_config_hashes(ConfigHashInputs {
            ruleset: &spec.ruleset,
            tunables: &spec.tunables,
            playbooks: &spec.playbooks,
            playbook_graphs: &spec.playbook_graphs,
            defenses: &spec.defenses,
            badges: &spec.badges,
            home_team: &spec.home_team,
            away_team: &spec.away_team,
            defense_strategy: spec.defense_strategy.as_ref(),
            shot_kinematics: spec.shot_kinematics.as_ref(),
        });
        let size = spec.to_canonical_le_bytes().len();
        if size > MAX_INIT_SPEC_BYTES {
            return Err(ConfigError::InitSpecTooLarge {
                bytes: size,
                limit: MAX_INIT_SPEC_BYTES,
            });
        }
    }
    Ok(())
}
