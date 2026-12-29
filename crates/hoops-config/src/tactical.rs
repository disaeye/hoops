use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hoops_core::*;
use serde::Deserialize;

use crate::compiler::compile_predicate_public;
use crate::error::ConfigError;
use crate::loader::{RawPredicateExpr, RawRoleDef, RawRotationScript, RawTeamFile};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTeamGameplan {
    pub defense_gameplan_id: String,
    role_defs: Vec<RawRoleDef>,
    situational_profiles: Vec<RawSituationalProfile>,
    #[serde(default)]
    defense_situational_overrides: Vec<RawDefenseSituationalOverride>,
    #[serde(default)]
    rotation_script: RawRotationScript,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefenseSituationalOverride {
    situation: GameSituation,
    defense_gameplan_id: String,
    #[serde(default)]
    opponent_predicates: Vec<RawPredicateExpr>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSituationalProfile {
    situation: GameSituation,
    spacing_id: String,
    action_weights: Vec<(String, f32)>,
    read_rule_set_id: String,
    matchup_hunt: Option<RawMatchupHunt>,
    tempo_profile: TempoProfile,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMatchupHunt {
    target_opp_predicates: Vec<RawPredicateExpr>,
    prefer_ball_screen_with_hunted_matchup: bool,
}

#[derive(Debug, Deserialize)]
struct RawSpacingTopology {
    topology_id: String,
    anchors: Vec<SpacingAnchorSpec>,
    slot_role_prefs: Vec<String>,
    drift_gain: f32,
    lift_gain: f32,
    fill_behind_gain: f32,
}

#[derive(Debug, Deserialize)]
struct RawReadRule {
    predicates: Vec<RawPredicateExpr>,
    utility_biases: OffensiveUtilityBias,
    #[serde(default)]
    chain_action: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawReadRuleSet {
    read_rule_set_id: String,
    rules: Vec<RawReadRule>,
}

fn sorted_toml_files(dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = fs::read_dir(dir)
        .map_err(|source| ConfigError::Io {
            path: dir.display().to_string(),
            source,
        })?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| ConfigError::Io {
            path: dir.display().to_string(),
            source,
        })?;
    paths.retain(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"));
    paths.sort();
    Ok(paths)
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Toml {
        path: path.display().to_string(),
        source,
    })
}

fn id_map(
    ids: impl IntoIterator<Item = String>,
    kind: &'static str,
) -> Result<BTreeMap<String, u16>, ConfigError> {
    let mut map = BTreeMap::new();
    for id in ids {
        if id.is_empty()
            || id.len() > 63
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err(ConfigError::Validation(format!("invalid {kind} id {id}")));
        }
        let next = u16::try_from(map.len())
            .map_err(|_| ConfigError::Validation(format!("too many {kind}s")))?;
        if map.insert(id.clone(), next).is_some() {
            return Err(ConfigError::Validation(format!("duplicate {kind} id {id}")));
        }
    }
    Ok(map)
}

fn checked_id(
    map: &BTreeMap<String, u16>,
    kind: &'static str,
    id: &str,
) -> Result<u16, ConfigError> {
    map.get(id).copied().ok_or_else(|| ConfigError::UnknownRef {
        kind,
        id: id.to_owned(),
    })
}

fn compile_primitive(
    primitive: CoopPrimitiveSpec,
    roles: &BTreeMap<String, u16>,
) -> Result<CompiledCoopPrimitive, ConfigError> {
    let role = |kind: &'static str, id: String| checked_id(roles, kind, &id);
    Ok(match primitive {
        CoopPrimitiveSpec::BallScreen {
            handler,
            screener,
            side,
            roll_bias,
            pop_bias,
            angle_bias_rad,
        } => CompiledCoopPrimitive::BallScreen {
            handler_role: role("role", handler)?,
            screener_role: role("role", screener)?,
            side,
            roll_bias,
            pop_bias,
            angle_bias_rad,
        },
        CoopPrimitiveSpec::Dho {
            handler,
            receiver,
            fake_keep,
        } => CompiledCoopPrimitive::Dho {
            handler_role: role("role", handler)?,
            receiver_role: role("role", receiver)?,
            fake_keep,
        },
        CoopPrimitiveSpec::OffBallScreen {
            screener,
            beneficiary,
            style,
        } => CompiledCoopPrimitive::OffBallScreen {
            screener_role: role("role", screener)?,
            beneficiary_role: role("role", beneficiary)?,
            style,
        },
        CoopPrimitiveSpec::GhostSlip {
            actor,
            beneficiary,
            pop_bias,
        } => CompiledCoopPrimitive::GhostSlip {
            actor_role: role("role", actor)?,
            beneficiary_role: role("role", beneficiary)?,
            pop_bias,
        },
        CoopPrimitiveSpec::PostSeal { actor, target } => CompiledCoopPrimitive::PostSeal {
            actor_role: role("role", actor)?,
            target_role: role("role", target)?,
        },
        CoopPrimitiveSpec::InboundClear {
            inbounder,
            primary_receiver,
            safety_receiver,
        } => CompiledCoopPrimitive::InboundClear {
            inbounder_role: role("role", inbounder)?,
            primary_receiver_role: role("role", primary_receiver)?,
            safety_receiver_role: role("role", safety_receiver)?,
        },
    })
}

fn compile_advance(
    cond: StepAdvanceCond,
    roles: &BTreeMap<String, u16>,
) -> Result<CompiledStepAdvanceCond, ConfigError> {
    Ok(match cond {
        StepAdvanceCond::ScreenPlanted { timeout_ds } => {
            CompiledStepAdvanceCond::ScreenPlanted { timeout_ds }
        }
        StepAdvanceCond::ScreenContact { timeout_ds } => {
            CompiledStepAdvanceCond::ScreenContact { timeout_ds }
        }
        StepAdvanceCond::PassCompleted { role, timeout_ds } => {
            CompiledStepAdvanceCond::PassCompleted {
                role_id: checked_id(roles, "role", &role)?,
                timeout_ds,
            }
        }
        StepAdvanceCond::DhoHandoff { timeout_ds } => {
            CompiledStepAdvanceCond::DhoHandoff { timeout_ds }
        }
        StepAdvanceCond::TimeoutDs { ds } => CompiledStepAdvanceCond::TimeoutDs { ds },
        StepAdvanceCond::AdvantageCreated { timeout_ds } => {
            CompiledStepAdvanceCond::AdvantageCreated { timeout_ds }
        }
    })
}

fn compile_action(
    raw: ActionTriggerSpec,
    actions: &BTreeMap<String, u16>,
    roles: &BTreeMap<String, u16>,
) -> Result<CompiledActionTrigger, ConfigError> {
    validate_action(&raw)
        .map_err(|e| ConfigError::Validation(format!("action {}: {e}", raw.action_id)))?;
    let action_id = checked_id(actions, "action", &raw.action_id)?;
    let step_count = u8::try_from(raw.steps.len()).unwrap_or(0);
    let mut steps = [const { None }; MAX_ACTION_STEPS];
    for (i, step) in raw.steps.into_iter().enumerate() {
        let primitive_count = u8::try_from(step.primitives.len()).unwrap_or(0);
        let mut primitives = [const { None }; MAX_STEP_PRIMITIVES];
        for (j, primitive) in step.primitives.into_iter().enumerate() {
            primitives[j] = Some(compile_primitive(primitive, roles)?);
        }
        let default_next = if step.terminal {
            ACTION_STEP_TERMINAL
        } else if let Some(next) = step.next_step {
            next
        } else if (i as u8).saturating_add(1) < step_count {
            (i as u8).saturating_add(1)
        } else {
            ACTION_STEP_TERMINAL
        };
        let branch_count = u8::try_from(step.branches.len()).unwrap_or(0);
        let mut branches = [const { None }; MAX_STEP_BRANCHES];
        for (b_idx, branch) in step.branches.into_iter().enumerate() {
            branches[b_idx] = Some(CompiledActionBranch {
                when: branch.when,
                next_step: branch.next_step,
            });
        }
        steps[i] = Some(CompiledActionStep {
            primitive_count,
            primitives,
            advance_on: compile_advance(step.advance_on, roles)?,
            default_next,
            branch_count,
            branches,
        });
    }
    Ok(CompiledActionTrigger {
        name: PlayId::new(&raw.action_id)
            .map_err(|error| ConfigError::Validation(format!("invalid action ID: {error}")))?,
        action_id,
        min_shot_clock_ds: raw.min_shot_clock_ds,
        step_count,
        steps,
    })
}

fn compile_roles(raw: &[String]) -> Result<BTreeMap<String, u16>, ConfigError> {
    id_map(raw.iter().cloned(), "role")
}

fn compile_team_gameplan(
    team: &RawTeamFile,
    team_id: u16,
    roles: &BTreeMap<String, u16>,
    spacings: &BTreeMap<String, u16>,
    actions: &BTreeMap<String, u16>,
    read_sets: &BTreeMap<String, u16>,
    defenses: &[CompiledDefenseGameplan],
) -> Result<CompiledTeamGameplan, ConfigError> {
    let raw = &team.gameplan;
    let invalid =
        |reason: &str| ConfigError::Validation(format!("team {} gameplan: {reason}", team.team_id));
    let defense_gameplan_id = defenses
        .iter()
        .position(|plan| plan.gameplan_id.as_str() == raw.defense_gameplan_id)
        .ok_or_else(|| ConfigError::UnknownRef {
            kind: "defensive_gameplan",
            id: raw.defense_gameplan_id.clone(),
        })? as u16;
    id_map(
        raw.role_defs.iter().map(|role| role.name.clone()),
        "team role",
    )?;
    let role_defs = raw
        .role_defs
        .iter()
        .map(|role| {
            Ok((
                checked_id(roles, "role", &role.name)?,
                compile_predicate_public(role.expr.clone())?,
            ))
        })
        .collect::<Result<Vec<_>, ConfigError>>()?;
    let mut situational_profiles = Vec::<CompiledSituationalProfile>::new();
    for profile in &raw.situational_profiles {
        if situational_profiles
            .iter()
            .any(|p| p.situation == profile.situation)
        {
            return Err(invalid("duplicate situation"));
        }
        if profile.tempo_profile.crash_offensive_rebounders > 5 {
            return Err(invalid("more than five offensive rebounders"));
        }
        if !profile
            .action_weights
            .iter()
            .any(|(_, weight)| *weight > 0.0)
            || profile
                .action_weights
                .iter()
                .any(|(_, weight)| !weight.is_finite() || *weight < 0.0)
        {
            return Err(invalid(
                "action weights must be finite, nonnegative and include a positive weight",
            ));
        }
        id_map(
            profile.action_weights.iter().map(|(id, _)| id.clone()),
            "profile action",
        )?;
        let action_weights = profile
            .action_weights
            .iter()
            .map(|(id, weight)| Ok((checked_id(actions, "action", id)?, *weight)))
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let matchup_hunt = profile
            .matchup_hunt
            .as_ref()
            .map(|hunt| {
                if hunt.target_opp_predicates.is_empty() {
                    return Err(invalid("matchup hunting requires an opponent predicate"));
                }
                Ok(MatchupHuntSpec {
                    target_opp_predicates: hunt
                        .target_opp_predicates
                        .iter()
                        .cloned()
                        .map(compile_predicate_public)
                        .collect::<Result<Vec<_>, _>>()?,
                    prefer_ball_screen_with_hunted_matchup: hunt
                        .prefer_ball_screen_with_hunted_matchup,
                })
            })
            .transpose()?;
        situational_profiles.push(CompiledSituationalProfile {
            situation: profile.situation,
            spacing_id: checked_id(spacings, "spacing", &profile.spacing_id)?,
            action_weights,
            read_rule_set_id: checked_id(read_sets, "read_rule_set", &profile.read_rule_set_id)?,
            matchup_hunt,
            tempo_profile: profile.tempo_profile,
        });
    }
    if !situational_profiles
        .iter()
        .any(|p| p.situation == GameSituation::RegularHalfcourt)
    {
        return Err(invalid("missing regular_halfcourt profile"));
    }
    let mut defense_situational_overrides = Vec::new();
    for override_spec in &raw.defense_situational_overrides {
        let defense_id = defenses
            .iter()
            .position(|plan| plan.gameplan_id.as_str() == override_spec.defense_gameplan_id)
            .ok_or_else(|| ConfigError::UnknownRef {
                kind: "defensive_gameplan",
                id: override_spec.defense_gameplan_id.clone(),
            })? as u16;
        if defense_situational_overrides.iter().any(
            |existing: &CompiledDefenseSituationalOverride| {
                existing.situation == override_spec.situation
                    && existing.defense_gameplan_id == defense_id
            },
        ) {
            return Err(invalid("duplicate defense situational override"));
        }
        defense_situational_overrides.push(CompiledDefenseSituationalOverride {
            situation: override_spec.situation,
            defense_gameplan_id: defense_id,
            opponent_predicates: override_spec
                .opponent_predicates
                .iter()
                .cloned()
                .map(compile_predicate_public)
                .collect::<Result<Vec<_>, _>>()?,
        });
    }
    if raw.rotation_script.stints.len() > 32 {
        return Err(invalid("rotation_script exceeds 32 stints"));
    }
    let mut rotation_script = CompiledRotationScript::default();
    for stint in &raw.rotation_script.stints {
        if stint.target_lineup_ranks.len() != 5 {
            return Err(invalid("rotation stint target_lineup_ranks len must be 5"));
        }
        if stint.start_game_clock_ds < stint.end_game_clock_ds {
            return Err(invalid(
                "rotation stint start_game_clock_ds must be >= end_game_clock_ds",
            ));
        }
        let mut ranks = [0u8; 5];
        for (i, &rank) in stint.target_lineup_ranks.iter().enumerate() {
            if usize::from(rank) >= team.players.len() {
                return Err(invalid("rotation stint rank out of roster bounds"));
            }
            ranks[i] = rank;
        }
        rotation_script.stints.push(CompiledRotationStint {
            quarter_mask: stint.quarter_mask,
            start_game_clock_ds: stint.start_game_clock_ds,
            end_game_clock_ds: stint.end_game_clock_ds,
            target_lineup_ranks: ranks,
        });
    }
    Ok(CompiledTeamGameplan {
        team_id,
        role_defs,
        situational_profiles,
        defense_gameplan_id,
        defense_situational_overrides,
        rotation_script,
    })
}

pub(crate) struct LoadedTacticalCatalog {
    pub catalog: CompiledTacticalCatalog,
    pub spacing_names: Vec<String>,
    pub read_rule_set_names: Vec<String>,
}

pub(crate) fn load_tactical_catalog_with_names(
    root: &Path,
    teams: &[RawTeamFile],
    defenses: &[CompiledDefenseGameplan],
) -> Result<LoadedTacticalCatalog, ConfigError> {
    let spacing_raw = sorted_toml_files(&root.join("spacings"))?
        .into_iter()
        .map(|p| read_toml::<RawSpacingTopology>(&p))
        .collect::<Result<Vec<_>, _>>()?;
    let action_raw = sorted_toml_files(&root.join("actions"))?
        .into_iter()
        .map(|p| read_toml::<ActionTriggerSpec>(&p))
        .collect::<Result<Vec<_>, _>>()?;
    let read_raw = sorted_toml_files(&root.join("offense_reads"))?
        .into_iter()
        .map(|p| read_toml::<RawReadRuleSet>(&p))
        .collect::<Result<Vec<_>, _>>()?;

    let mut role_names = spacing_raw
        .iter()
        .flat_map(|spacing| spacing.slot_role_prefs.iter().cloned())
        .collect::<Vec<_>>();
    for action in &action_raw {
        for step in &action.steps {
            for primitive in &step.primitives {
                match primitive {
                    CoopPrimitiveSpec::BallScreen {
                        handler, screener, ..
                    } => role_names.extend([handler.clone(), screener.clone()]),
                    CoopPrimitiveSpec::Dho {
                        handler, receiver, ..
                    } => role_names.extend([handler.clone(), receiver.clone()]),
                    CoopPrimitiveSpec::OffBallScreen {
                        screener,
                        beneficiary,
                        ..
                    } => role_names.extend([screener.clone(), beneficiary.clone()]),
                    CoopPrimitiveSpec::GhostSlip {
                        actor, beneficiary, ..
                    } => role_names.extend([actor.clone(), beneficiary.clone()]),
                    CoopPrimitiveSpec::PostSeal { actor, target } => {
                        role_names.extend([actor.clone(), target.clone()])
                    }
                    CoopPrimitiveSpec::InboundClear {
                        inbounder,
                        primary_receiver,
                        safety_receiver,
                    } => role_names.extend([
                        inbounder.clone(),
                        primary_receiver.clone(),
                        safety_receiver.clone(),
                    ]),
                }
            }
        }
    }
    role_names.extend(
        teams
            .iter()
            .flat_map(|team| team.gameplan.role_defs.iter().map(|role| role.name.clone())),
    );
    role_names.sort();
    role_names.dedup();
    let roles = compile_roles(&role_names)?;
    let spacing_ids = id_map(spacing_raw.iter().map(|s| s.topology_id.clone()), "spacing")?;
    let action_ids = id_map(action_raw.iter().map(|a| a.action_id.clone()), "action")?;
    let read_ids = id_map(
        read_raw.iter().map(|r| r.read_rule_set_id.clone()),
        "read_rule_set",
    )?;

    let mut spacings = Vec::new();
    for raw in spacing_raw {
        validate_spacing(&SpacingTopologySpec {
            topology_id: raw.topology_id.clone(),
            anchors: raw.anchors.clone().try_into().map_err(|_| {
                ConfigError::Validation("spacing must have exactly five anchors".into())
            })?,
            slot_role_prefs: raw.slot_role_prefs.clone().try_into().map_err(|_| {
                ConfigError::Validation("spacing must have exactly five role preferences".into())
            })?,
            drift_gain: raw.drift_gain,
            lift_gain: raw.lift_gain,
            fill_behind_gain: raw.fill_behind_gain,
        })
        .map_err(|e| ConfigError::Validation(e.into()))?;
        let anchors: [SpacingAnchorSpec; MAX_SPACING_ANCHORS] =
            raw.anchors.try_into().map_err(|_| {
                ConfigError::Validation("spacing must have exactly five anchors".into())
            })?;
        let prefs: [String; MAX_SPACING_ANCHORS] =
            raw.slot_role_prefs.try_into().map_err(|_| {
                ConfigError::Validation("spacing must have exactly five role preferences".into())
            })?;
        let mut compiled = [CompiledSpacingAnchor {
            dist_rim_m: 0.0,
            angle_rad: 0.0,
            side_policy: SidePolicy::Center,
            float_radius_m: 0.0,
            role_id: 0,
        }; MAX_SPACING_ANCHORS];
        for i in 0..MAX_SPACING_ANCHORS {
            compiled[i] = CompiledSpacingAnchor {
                dist_rim_m: anchors[i].dist_rim_m as f32,
                angle_rad: anchors[i].angle_rad as f32,
                side_policy: anchors[i].side_policy,
                float_radius_m: anchors[i].float_radius_m as f32,
                role_id: checked_id(&roles, "role", &prefs[i])?,
            };
        }
        spacings.push(CompiledSpacingTopology {
            topology_id: checked_id(&spacing_ids, "spacing", &raw.topology_id)?,
            anchors: compiled,
            drift_gain: raw.drift_gain,
            lift_gain: raw.lift_gain,
            fill_behind_gain: raw.fill_behind_gain,
        });
    }

    let mut actions = Vec::new();
    for raw in action_raw {
        actions.push(compile_action(raw, &action_ids, &roles)?);
    }
    let mut read_rule_sets = Vec::new();
    for raw in read_raw {
        let mut rules = Vec::new();
        for rule in raw.rules {
            let predicates = rule
                .predicates
                .into_iter()
                .map(crate::compiler::compile_offensive_read_predicate)
                .collect::<Result<Vec<_>, _>>()?;
            if predicates.is_empty() {
                return Err(ConfigError::Validation(
                    "offensive read rule needs a predicate".into(),
                ));
            }
            let biases = rule.utility_biases;
            if [
                biases.pullup_3_bias,
                biases.downhill_drive_bias,
                biases.short_roll_pass_bias,
                biases.pop_out_bias,
                biases.post_punish_bias,
                biases.weakside_cut_bias,
                biases.swing_reset_bias,
            ]
            .iter()
            .any(|v| !v.is_finite())
            {
                return Err(ConfigError::Validation(
                    "offensive read utility bias must be finite".into(),
                ));
            }
            rules.push(CompiledOffensiveReadRule {
                predicates,
                utility_biases: rule.utility_biases,
                chain_action: rule
                    .chain_action
                    .as_deref()
                    .map(|id| checked_id(&action_ids, "action", id))
                    .transpose()?,
            });
        }
        read_rule_sets.push(CompiledOffensiveReadRuleSet {
            read_rule_set_id: checked_id(&read_ids, "read_rule_set", &raw.read_rule_set_id)?,
            rules,
        });
    }
    let team_ids = id_map(teams.iter().map(|team| team.team_id.clone()), "team")?;
    let team_gameplans = teams
        .iter()
        .map(|team| {
            compile_team_gameplan(
                team,
                team_ids[&team.team_id],
                &roles,
                &spacing_ids,
                &action_ids,
                &read_ids,
                defenses,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let catalog = CompiledTacticalCatalog {
        spacings,
        actions,
        read_rule_sets,
        team_gameplans,
        role_names,
    };
    catalog
        .validate()
        .map_err(|error| ConfigError::Validation(format!("invalid tactical catalog: {error}")))?;
    let mut spacing_names = vec![String::new(); spacing_ids.len()];
    for (name, id) in spacing_ids {
        spacing_names[usize::from(id)] = name;
    }
    let mut read_rule_set_names = vec![String::new(); read_ids.len()];
    for (name, id) in read_ids {
        read_rule_set_names[usize::from(id)] = name;
    }
    Ok(LoadedTacticalCatalog {
        catalog,
        spacing_names,
        read_rule_set_names,
    })
}
