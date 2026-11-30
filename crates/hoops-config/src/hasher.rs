use hoops_core::{
    defense_strategy_extension_bytes, playbook_graphs_extension_bytes, sha256_bytes, BadgeDef,
    CanonicalLeBytes, CompiledDefenseGameplan, CompiledDefenseStrategyV2, CompiledPlaybook,
    CompiledPlaybookGraphV2, CompiledTeamSnapshot, ConfigHashes, EngineTunables, RuleSet,
};

pub fn compute_config_hashes(
    ruleset: &RuleSet,
    tunables: &EngineTunables,
    playbooks: &[CompiledPlaybook],
    playbook_graphs: &[CompiledPlaybookGraphV2],
    defenses: &[CompiledDefenseGameplan],
    badges: &[BadgeDef],
    home_team: &CompiledTeamSnapshot,
    away_team: &CompiledTeamSnapshot,
    defense_strategy: Option<&CompiledDefenseStrategyV2>,
) -> ConfigHashes {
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
        tunables_sha256: sha256_bytes(&tunables.to_canonical_le_bytes()),
        playbooks_sha256: sha256_bytes(&playbook_bytes),
        defenses_sha256: sha256_bytes(&defense_bytes),
        badges_sha256: sha256_bytes(&badges.to_vec().to_canonical_le_bytes()),
        rosters_sha256: sha256_bytes(&roster_bytes),
    }
}
