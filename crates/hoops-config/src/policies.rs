//! Strict, match-local policy profiles. This layer does not change the canonical match spec.
use std::{collections::BTreeMap, fs, path::Path};

use hoops_core::execution_hooks::{
    DecisionPoint, DecisionPointId, MatchPolicies, OnBallAction, PersonalScope, PolicyRegistry,
    StrictOffBall, StrictShotMotion, TeamSide, BUILTIN_POLICY_ID,
};
use hoops_core::perception::request::ContestIntent;
use hoops_core::{tactics::CandidateAction, CompiledTeamSnapshot, MatchInitSpecV2};
use serde::Deserialize;

use crate::ConfigError;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyProfile {
    global_default: Option<String>,
    #[serde(default)]
    home: TeamProfile,
    #[serde(default)]
    away: TeamProfile,
    #[serde(default)]
    implementations: BTreeMap<String, BuiltinPolicy>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamProfile {
    default: Option<String>,
    #[serde(default)]
    points: BTreeMap<String, String>,
    #[serde(default)]
    players: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    slots: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum BuiltinPolicy {
    /// Choose the first available action whose name matches the preference.
    /// Abstain if the engine's mask excludes every configured preference.
    ScriptedOnBall {
        prefer: Vec<ActionKind>,
    },
    StrictLocalSpacing,
    StrictContest {
        jump: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
enum ActionKind {
    Hold = 0,
    Pass = 1,
    Shoot = 2,
    Drive = 3,
    Pivot = 4,
    FollowPlay = 5,
    PumpFake = 6,
}

impl From<CandidateAction> for ActionKind {
    fn from(action: CandidateAction) -> Self {
        match action {
            CandidateAction::Hold => Self::Hold,
            CandidateAction::Pass { .. } => Self::Pass,
            CandidateAction::Shoot => Self::Shoot,
            CandidateAction::Drive { .. } => Self::Drive,
            CandidateAction::Pivot { .. } => Self::Pivot,
            CandidateAction::FollowPlay => Self::FollowPlay,
            CandidateAction::PumpFake => Self::PumpFake,
        }
    }
}

impl PolicyProfile {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let path_string = path.display().to_string();
        let body = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path_string.clone(),
            source,
        })?;
        toml::from_str(&body).map_err(|source| ConfigError::Toml {
            path: path_string,
            source,
        })
    }

    pub fn from_toml(body: &str) -> Result<Self, ConfigError> {
        toml::from_str(body).map_err(|source| ConfigError::Toml {
            path: "<policy profile>".into(),
            source,
        })
    }

    /// Compile the profile against the actual rosters and the caller's registered policies.
    pub fn compile(
        self,
        spec: &MatchInitSpecV2,
        mut registry: PolicyRegistry,
    ) -> Result<MatchPolicies, ConfigError> {
        for (id, implementation) in self.implementations {
            match implementation {
                BuiltinPolicy::StrictLocalSpacing => registry
                    .register_with_params::<StrictOffBall, _>(
                        &id,
                        b"strict_local_spacing/v1",
                        |request, _| {
                            Ok(Some(hoops_core::offball::local_spacing(
                                request.observation,
                            )))
                        },
                    )
                    .map_err(|error| ConfigError::Validation(format!("policy {id}: {error}")))?,
                BuiltinPolicy::StrictContest { jump } => {
                    let params = [b"strict_contest/v1".as_slice(), &[u8::from(jump)]].concat();
                    registry
                        .register_with_params::<StrictShotMotion, _>(
                            &id,
                            &params,
                            move |request, _| {
                                Ok(Some(
                                    if jump && request.candidates.contains(&ContestIntent::Jump) {
                                        ContestIntent::Jump
                                    } else {
                                        ContestIntent::StayDown
                                    },
                                ))
                            },
                        )
                        .map_err(|error| {
                            ConfigError::Validation(format!("policy {id}: {error}"))
                        })?;
                }
                BuiltinPolicy::ScriptedOnBall { prefer } => {
                    if prefer.is_empty()
                        || prefer.len() > 7
                        || prefer
                            .iter()
                            .enumerate()
                            .any(|(i, kind)| prefer[..i].contains(kind))
                    {
                        return Err(ConfigError::Validation(format!(
                            "policy {id}: prefer must contain 1..=7 distinct actions"
                        )));
                    }
                    // Fingerprint the schema and ordered action preferences, not TOML formatting.
                    let mut params = b"scripted_on_ball/v1\0".to_vec();
                    params.extend(prefer.iter().map(|&kind| kind as u8));
                    registry
                        .register_with_params::<OnBallAction, _>(&id, &params, move |request, _| {
                            Ok(prefer.iter().find_map(|&kind| {
                                request
                                    .candidates
                                    .iter()
                                    .copied()
                                    .find(|&action| ActionKind::from(action) == kind)
                            }))
                        })
                        .map_err(|error| {
                            ConfigError::Validation(format!(
                                "policy {id} for {}: {error}",
                                OnBallAction::ID.name()
                            ))
                        })?;
                }
            }
        }
        if let Some(id) = &self.global_default {
            registry.validate_reference(id).map_err(|error| {
                ConfigError::Validation(format!("global_default {id}: {error}"))
            })?;
        }
        for (side, profile) in [("home", &self.home), ("away", &self.away)] {
            if let Some(id) = &profile.default {
                registry.validate_reference(id).map_err(|error| {
                    ConfigError::Validation(format!("{side}.default {id}: {error}"))
                })?;
            }
        }
        let mut policies = MatchPolicies::new(registry);
        let global = self.global_default.as_deref().unwrap_or(BUILTIN_POLICY_ID);
        compile_team(
            &mut policies,
            TeamSide::Home,
            &spec.home_team,
            self.home,
            global,
        )?;
        compile_team(
            &mut policies,
            TeamSide::Away,
            &spec.away_team,
            self.away,
            global,
        )?;
        Ok(policies)
    }
}

fn point_id(name: &str) -> Result<DecisionPointId, ConfigError> {
    DecisionPointId::from_name(name).ok_or_else(|| ConfigError::UnknownRef {
        kind: "decision point",
        id: name.into(),
    })
}

fn compile_team(
    result: &mut MatchPolicies,
    side: TeamSide,
    team: &CompiledTeamSnapshot,
    profile: TeamProfile,
    global: &str,
) -> Result<(), ConfigError> {
    let default = profile.default.as_deref().unwrap_or(global);
    for point in profile.points.keys() {
        point_id(point)?;
    }
    for &point in DecisionPointId::ALL {
        let id = profile
            .points
            .get(point.name())
            .map_or(default, String::as_str);
        result.bind(side, point, id).map_err(|error| {
            ConfigError::Validation(format!("{side:?}.{} -> {id}: {error}", point.name()))
        })?;
    }
    for (player, bindings) in profile.players {
        let mut ranks = team
            .players
            .iter()
            .enumerate()
            .filter(|(_, p)| p.player_id == player);
        let rank = ranks
            .next()
            .map(|(rank, _)| rank)
            .filter(|&rank| rank < 15 && ranks.next().is_none())
            .ok_or_else(|| ConfigError::UnknownRef {
                kind: "unique player on selected team",
                id: format!("{side:?}.{player}"),
            })?;
        bind_individual(
            result,
            side,
            PersonalScope::RosterRank(rank as u8),
            bindings,
        )?;
    }
    for (slot, bindings) in profile.slots {
        let rank = slot
            .parse::<u8>()
            .ok()
            .filter(|&n| n < 5 && n.to_string() == slot)
            .ok_or_else(|| {
                ConfigError::Validation(format!("{side:?} lineup slot {slot:?} must be 0..=4"))
            })?;
        bind_individual(result, side, PersonalScope::LineupSlot(rank), bindings)?;
    }
    Ok(())
}

fn bind_individual(
    result: &mut MatchPolicies,
    side: TeamSide,
    scope: PersonalScope,
    bindings: BTreeMap<String, String>,
) -> Result<(), ConfigError> {
    for (point, id) in bindings {
        result
            .bind_personal(side, point_id(&point)?, scope, &id)
            .map_err(|error| {
                ConfigError::Validation(format!("{side:?}.{scope:?}.{point} -> {id}: {error}"))
            })?;
    }
    Ok(())
}
