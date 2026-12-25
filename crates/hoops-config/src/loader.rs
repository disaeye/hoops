use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hoops_core::*;
use serde::Deserialize;

use crate::compiler::{
    compile_defense, compile_team, validate_badges, validate_ruleset, validate_tunables,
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

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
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
#[serde(deny_unknown_fields)]
pub struct RawOffBallScreenRule {
    pub style: Option<OffBallScreenStyle>,
    #[serde(default)]
    pub predicates: Vec<RawPredicateExpr>,
    pub coverage: OffBallScreenCoverage,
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
    pub offball_screen_rules: Vec<RawOffBallScreenRule>,
    #[serde(default)]
    pub adaptation_triggers: Vec<RawAdaptationTrigger>,
    #[serde(default = "default_domino_rotation")]
    pub domino_rotation: [u8; 5],
    #[serde(default)]
    pub opponent_adjustments: Vec<RawOpponentAdjustment>,
    #[serde(default)]
    pub lineup_constraints: Option<RawLineupConstraints>,
    #[serde(default)]
    pub closing_lineup_ranks: Option<[u8; 5]>,
    #[serde(default)]
    pub stagger_groups: Vec<[u8; 2]>,
    #[serde(default)]
    pub sideline_trap_enabled: bool,
    #[serde(default)]
    pub possession_platoons: Vec<[u8; 2]>,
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

fn default_domino_rotation() -> [u8; 5] {
    IDENTITY_DOMINO_ROTATION
}

fn one_f64() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTeamTactics {
    pub pace: u8,
    pub transition_push: u8,
    pub default_spacing: u8,
    pub primary_handlers: Vec<u8>,
    pub orb_crash_count: u8,
    pub sag_off_3pt_threshold: u8,
    pub foul_up_three_policy: FoulUpThreePolicy,
    #[serde(default)]
    pub matchup_overrides: Vec<(u8, u8)>,
    pub full_court_press_clutch: bool,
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
#[serde(deny_unknown_fields)]
pub struct RawTeamFile {
    pub team_id: String,
    pub tactics: RawTeamTactics,
    pub gameplan: crate::tactical::RawTeamGameplan,
    pub players: Vec<RawPlayer>,
}

#[derive(Debug, Clone)]
pub struct ConfigBundle {
    pub nba_ruleset: RuleSet,
    pub fiba_ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub badges: Vec<BadgeDef>,
    tactical_catalog: CompiledTacticalCatalog,
    spacing_names: Vec<String>,
    read_rule_set_names: Vec<String>,
    tactical_team_indexes: BTreeMap<String, usize>,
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
        let mut raw_teams = sorted_toml_files(&root.join("teams"))?
            .into_iter()
            .map(|p| read_toml::<RawTeamFile>(&p))
            .collect::<Result<Vec<_>, _>>()?;
        raw_teams.sort_by(|a, b| a.team_id.cmp(&b.team_id));
        let loaded_tactics =
            crate::tactical::load_tactical_catalog_with_names(root, &raw_teams, &defenses)?;
        let tactical_catalog = loaded_tactics.catalog;
        let spacing_names = loaded_tactics.spacing_names;
        let read_rule_set_names = loaded_tactics.read_rule_set_names;
        let tactical_team_indexes = raw_teams
            .iter()
            .enumerate()
            .map(|(index, team)| (team.team_id.clone(), index))
            .collect();
        for raw in raw_teams {
            teams.push(compile_team(raw, &nba_ruleset, &badge_map)?);
        }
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
            tactical_catalog,
            spacing_names,
            read_rule_set_names,
            tactical_team_indexes,
            defenses,
            teams,
            shot_kinematics,
        })
    }

    pub fn tactical_catalog(&self) -> &CompiledTacticalCatalog {
        &self.tactical_catalog
    }

    pub fn spacing_names(&self) -> &[String] {
        &self.spacing_names
    }

    pub fn read_rule_set_names(&self) -> &[String] {
        &self.read_rule_set_names
    }

    pub fn team_gameplan_for_team(&self, team_id: &str) -> Option<&CompiledTeamGameplan> {
        let index = *self.tactical_team_indexes.get(team_id)?;
        self.tactical_catalog.team_gameplans.get(index)
    }

    pub fn defense_gameplan_id_for_team(&self, team_id: &str) -> Option<&str> {
        let index = *self.tactical_team_indexes.get(team_id)?;
        let plan = self.tactical_catalog.team_gameplans.get(index)?;
        self.defenses
            .get(usize::from(plan.defense_gameplan_id))
            .map(|defense| defense.gameplan_id.as_str())
    }

    fn match_tactical_catalog(
        &self,
        team_ids: [&str; 2],
    ) -> Result<CompiledTacticalCatalog, ConfigError> {
        let mut team_gameplans = Vec::with_capacity(2);
        for (side, id) in team_ids.into_iter().enumerate() {
            let index =
                *self
                    .tactical_team_indexes
                    .get(id)
                    .ok_or_else(|| ConfigError::UnknownRef {
                        kind: "team gameplan",
                        id: id.to_owned(),
                    })?;
            let mut plan = self.tactical_catalog.team_gameplans[index].clone();
            plan.team_id = side as u16;
            team_gameplans.push(plan);
        }
        Ok(CompiledTacticalCatalog {
            spacings: self.tactical_catalog.spacings.clone(),
            actions: self.tactical_catalog.actions.clone(),
            read_rule_sets: self.tactical_catalog.read_rule_sets.clone(),
            role_names: self.tactical_catalog.role_names.clone(),
            team_gameplans,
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

        let tactical_catalog = self.match_tactical_catalog([home_team_id, away_team_id])?;
        let config_hashes = compute_config_hashes(ConfigHashInputs {
            ruleset: &ruleset,
            tunables: &self.tunables,
            tactical_catalog: Some(&tactical_catalog),
            defenses: &self.defenses,
            badges: &self.badges,
            home_team: &home_team,
            away_team: &away_team,
            shot_kinematics: self.shot_kinematics.as_ref(),
        });

        let spec = MatchInitSpecV2 {
            schema_version: MATCH_INIT_SCHEMA_VERSION,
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
            defenses: self.defenses.clone(),
            badges: self.badges.clone(),
            home_team,
            away_team,
            state_hash_mode,
            tactical_catalog: Some(tactical_catalog),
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
        let previous_playbooks_hash = spec.config_hashes.playbooks_sha256;
        let previous_defenses_hash = spec.config_hashes.defenses_sha256;
        spec.config_hashes = compute_config_hashes(ConfigHashInputs {
            ruleset: &spec.ruleset,
            tunables: &spec.tunables,
            tactical_catalog: spec.tactical_catalog.as_ref(),
            defenses: &spec.defenses,
            badges: &spec.badges,
            home_team: &spec.home_team,
            away_team: &spec.away_team,
            shot_kinematics: spec.shot_kinematics.as_ref(),
        });
        spec.config_hashes.playbooks_sha256 = previous_playbooks_hash;
        spec.config_hashes.defenses_sha256 = previous_defenses_hash;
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
