use hoops_core::{
    defense_strategy_extension_bytes, playbook_graphs_extension_bytes, sha256_bytes,
    shot_kinematics_extension_bytes, BadgeDef,
    CanonicalLeBytes, CompiledDefenseGameplan, CompiledDefenseStrategyV2, CompiledPlaybook,
    CompiledPlaybookGraphV2, CompiledTeamSnapshot, ConfigHashes, EngineTunables, RuleSet,
    ShotKinematicsConfigV1,
};

pub struct ConfigHashInputs<'a> {
    pub ruleset: &'a RuleSet,
    pub tunables: &'a EngineTunables,
    pub playbooks: &'a [CompiledPlaybook],
    pub playbook_graphs: &'a [CompiledPlaybookGraphV2],
    pub defenses: &'a [CompiledDefenseGameplan],
    pub badges: &'a [BadgeDef],
    pub home_team: &'a CompiledTeamSnapshot,
    pub away_team: &'a CompiledTeamSnapshot,
    pub defense_strategy: Option<&'a CompiledDefenseStrategyV2>,
    pub shot_kinematics: Option<&'a ShotKinematicsConfigV1>,
}

pub fn compute_config_hashes(inputs: ConfigHashInputs<'_>) -> ConfigHashes {
    let ConfigHashInputs {
        ruleset,
        tunables,
        playbooks,
        playbook_graphs,
        defenses,
        badges,
        home_team,
        away_team,
        defense_strategy,
        shot_kinematics,
    } = inputs;
    let mut roster_bytes = home_team.to_canonical_le_bytes();
    roster_bytes.extend_from_slice(&away_team.to_canonical_le_bytes());

    let mut playbook_bytes = playbooks.to_vec().to_canonical_le_bytes();
    if !playbook_graphs.is_empty() {
        playbook_bytes.extend_from_slice(&playbook_graphs_extension_bytes(playbook_graphs));
    }

    let mut defense_bytes = defenses.to_vec().to_canonical_le_bytes();
    defense_bytes.extend_from_slice(&defense_strategy_extension_bytes(defense_strategy));

    ConfigHashes {
        ruleset_sha256: sha256_bytes(&ruleset.to_canonical_le_bytes()),
        tunables_sha256: {
            let mut tunables_bytes = tunables.to_canonical_le_bytes();
            if shot_kinematics.is_some() {
                tunables_bytes.extend_from_slice(&shot_kinematics_extension_bytes(shot_kinematics));
            }
            sha256_bytes(&tunables_bytes)
        },
        playbooks_sha256: sha256_bytes(&playbook_bytes),
        defenses_sha256: sha256_bytes(&defense_bytes),
        badges_sha256: sha256_bytes(&badges.to_vec().to_canonical_le_bytes()),
        rosters_sha256: sha256_bytes(&roster_bytes),
    }
}
