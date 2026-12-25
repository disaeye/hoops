use std::collections::{BTreeMap, BTreeSet};

use hoops_core::*;

use crate::error::ConfigError;
use crate::functional::{derive_functional_profile, natural_tier};
use crate::loader::{
    RawDefenseFile, RawFunctionalProfileOverride, RawMetricKey, RawPredicateExpr, RawTeamFile,
};

/// Resolve an authoritative `SlotMetricKey` / `PredicateExpr.metric_key` string name to its `u16` ID.
pub fn metric_key_from_name(name: &str) -> Option<u16> {
    if let Some(attr) = AttrIdx::from_name(name) {
        return Some(attr.metric_key());
    }
    match name {
        // 0..=6 PhysicalProfile
        "height_cm" => Some(0),
        "wingspan_cm" => Some(1),
        "standing_reach_cm" => Some(2),
        "weight_kg" => Some(3),
        "age" => Some(4),
        "dominant_hand" => Some(5),
        "display_position" => Some(6),

        // 45..=53 PlayerFunctionalProfile scores
        "primary_creator" => Some(45),
        "secondary_handler" => Some(46),
        "spacer" => Some(47),
        "movement_shooter" => Some(48),
        "roll_finisher" => Some(49),
        "post_hub" => Some(50),
        "point_of_attack" => Some(51),
        "rim_protection" => Some(52),
        "switchability" => Some(53),

        // 54..=59 Defensive context metrics
        "matchup_height_diff_cm" => Some(54),
        "shot_clock_ds" => Some(55),
        "game_clock_ds" => Some(56),
        "score_diff" => Some(57),
        "handler_shot_range_m" | "shooter_range_m" => Some(58),
        "defender_fouls" => Some(59),

        // 60..=69 PlayerTendencies
        "zone_rim" | "zone_weight_rim" => Some(60),
        "zone_short_mid" | "zone_weight_short_mid" => Some(61),
        "zone_long_mid" | "zone_weight_long_mid" => Some(62),
        "zone_corner_3" | "zone_corner3" | "zone_weight_corner3" => Some(63),
        "zone_above_break_3" | "zone_above_break3" | "zone_weight_above_break3" => Some(64),
        "drive_vs_pullup" => Some(65),
        "pass_vs_shoot" => Some(66),
        "pnr_roll_vs_pop" => Some(67),
        "crash_orb" => Some(68),
        "gamble_steal" => Some(69),

        "observed_pnr_coverage" => Some(OffensiveContextMetric::ObservedPnrCoverage as u16),
        "defender_gap_to_shooter_m" => Some(OffensiveContextMetric::DefenderGapToShooterM as u16),
        "handler_double_teamed" => Some(OffensiveContextMetric::HandlerDoubleTeamed as u16),
        "matchup_speed_diff" => Some(OffensiveContextMetric::MatchupSpeedDiff as u16),
        "defense_is_zone" => Some(OffensiveContextMetric::DefenseIsZone as u16),
        "defense_is_pressing" => Some(OffensiveContextMetric::DefenseIsPressing as u16),
        "paint_defender_count" => Some(OffensiveContextMetric::PaintDefenderCount as u16),

        _ => None,
    }
}

/// Resolve a `RawMetricKey` (integer ID or named string) into a validated `u16` metric key.
pub fn resolve_metric_key(raw: &RawMetricKey) -> Result<u16, ConfigError> {
    match raw {
        RawMetricKey::Id(id) => {
            if *id <= OffensiveContextMetric::LAST_KEY {
                Ok(*id)
            } else {
                Err(ConfigError::Validation(format!(
                    "metric_key ID {} out of valid range 0..={}",
                    id,
                    OffensiveContextMetric::LAST_KEY
                )))
            }
        }
        RawMetricKey::Name(name) => {
            metric_key_from_name(name).ok_or_else(|| ConfigError::UnknownRef {
                kind: "metric_key",
                id: name.clone(),
            })
        }
    }
}

fn is_player_slot_metric_key(id: u16) -> bool {
    matches!(id, 0..=53 | 60..=69)
}

fn is_context_metric_key(id: u16) -> bool {
    matches!(id, 54..=59)
}

pub fn validate_ruleset(r: &RuleSet) -> Result<(), ConfigError> {
    validate_id_string(&r.rule_id)
        .map_err(|e| ConfigError::Validation(format!("invalid rule_id: {e}")))?;
    let c = &r.court;
    if !(28.0..=50.0).contains(&c.length_m) || !(15.0..=30.0).contains(&c.width_m) {
        return Err(ConfigError::Validation(
            "court length_m must be in [28.0, 50.0] and width_m in [15.0, 30.0]".to_owned(),
        ));
    }
    if !(2.0..=6.0).contains(&c.oob_runoff_m) {
        return Err(ConfigError::Validation(format!(
            "oob_runoff_m {} outside required [2.0, 6.0]",
            c.oob_runoff_m
        )));
    }
    if r.roster.max_team_players < 5 || r.roster.max_team_players > 15 {
        return Err(ConfigError::Validation(
            "max_team_players must be in 5..=15".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_tunables(t: &EngineTunables) -> Result<(), ConfigError> {
    // Revision 1 predates the four physics parameter arrays; revision 2 adds them.
    // Both are accepted on input and upgraded to the current revision on load.
    if t.tunables_schema_version != 1 && t.tunables_schema_version != EngineTunables::WIRE_V2 {
        return Err(ConfigError::Validation(format!(
            "unsupported tunables_schema_version {}",
            t.tunables_schema_version
        )));
    }

    // These revision-2 controls are consumed in the 10 Hz physics hot path. Reject
    // non-finite or physically unbounded values before they reach analytic solvers.
    if !t.physics_parameters_are_safe() {
        return Err(ConfigError::Validation(
            "physics parameter arrays outside safe ranges".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_tunables_with_registry(
    tunables: &EngineTunables,
    registry: &crate::registry::ParamRegistryFile,
) -> Result<(), ConfigError> {
    crate::registry::validate_tunables_with_registry(tunables, registry)
}

pub fn validate_badges(badges: &[BadgeDef]) -> Result<BTreeMap<String, u16>, ConfigError> {
    let mut map = BTreeMap::new();
    for (i, b) in badges.iter().enumerate() {
        validate_id_string(&b.badge_id)
            .map_err(|e| ConfigError::Validation(format!("invalid badge_id: {e}")))?;
        if !b.value.is_finite() {
            return Err(ConfigError::Validation(format!(
                "non-finite badge value in {}",
                b.badge_id
            )));
        }
        if map.insert(b.badge_id.clone(), i as u16).is_some() {
            return Err(ConfigError::Validation(format!(
                "duplicate badge_id {}",
                b.badge_id
            )));
        }
    }
    Ok(map)
}

fn compile_predicate(raw: RawPredicateExpr) -> Result<PredicateExpr, ConfigError> {
    compile_predicate_in_context(raw, false)
}

pub(crate) fn compile_offensive_read_predicate(
    raw: RawPredicateExpr,
) -> Result<PredicateExpr, ConfigError> {
    compile_predicate_in_context(raw, true)
}

fn compile_predicate_in_context(
    raw: RawPredicateExpr,
    offensive_read: bool,
) -> Result<PredicateExpr, ConfigError> {
    let compile_child = |raw| compile_predicate_in_context(raw, offensive_read);
    let expr = match raw {
        RawPredicateExpr::All { items } => PredicateExpr::All(
            items
                .into_iter()
                .map(compile_child)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        RawPredicateExpr::Any { items } => PredicateExpr::Any(
            items
                .into_iter()
                .map(compile_child)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        RawPredicateExpr::Not { inner } => PredicateExpr::Not(Box::new(compile_child(*inner)?)),
        RawPredicateExpr::Cmp {
            subject,
            metric_key,
            op,
            val,
        } => {
            if subject > 4 {
                return Err(ConfigError::Validation(format!(
                    "predicate subject {} out of valid range 0..=4",
                    subject
                )));
            }
            if op > 3 {
                return Err(ConfigError::Validation(format!(
                    "predicate op {} out of valid range 0..=3",
                    op
                )));
            }
            let key = resolve_metric_key(&metric_key)?;
            let offensive_context = (OffensiveContextMetric::FIRST_KEY
                ..=OffensiveContextMetric::LAST_KEY)
                .contains(&key);
            if subject == 4
                && !(is_context_metric_key(key) || (offensive_read && offensive_context))
            {
                return Err(ConfigError::Validation(format!(
                    "context predicate (subject=4) cannot use metric_key {key} here"
                )));
            }
            if subject < 4 && !is_player_slot_metric_key(key) {
                return Err(ConfigError::Validation(format!(
                    "player predicate (subject={}) cannot use context metric_key {}",
                    subject, key
                )));
            }
            if !val.is_finite() {
                return Err(ConfigError::Validation(
                    "non-finite predicate value".to_owned(),
                ));
            }
            PredicateExpr::Cmp {
                subject,
                metric_key: key,
                op,
                val,
            }
        }
    };
    if expr.depth() > PredicateExpr::MAX_DEPTH {
        return Err(ConfigError::Validation(format!(
            "predicate nesting depth {} exceeds maximum {}",
            expr.depth(),
            PredicateExpr::MAX_DEPTH,
        )));
    }
    Ok(expr)
}

pub(crate) fn compile_predicate_public(
    raw: RawPredicateExpr,
) -> Result<PredicateExpr, ConfigError> {
    compile_predicate(raw)
}

pub fn compile_defense(raw: RawDefenseFile) -> Result<CompiledDefenseGameplan, ConfigError> {
    let gameplan_id = GameplanId::new(&raw.gameplan_id)
        .map_err(|e| ConfigError::Validation(format!("invalid gameplan_id: {e}")))?;
    if raw.base_scheme > 3 {
        return Err(ConfigError::Validation(format!(
            "defense {} base_scheme {} out of range 0..=3",
            raw.gameplan_id, raw.base_scheme
        )));
    }

    let mut role_defs = Vec::with_capacity(raw.role_defs.len());
    let mut defined_roles = BTreeSet::new();
    for rd in raw.role_defs {
        validate_id_string(&rd.name)
            .map_err(|e| ConfigError::Validation(format!("invalid role_def name: {e}")))?;
        let compiled_expr = compile_predicate(rd.expr)?;
        defined_roles.insert(rd.name.clone());
        role_defs.push((rd.name, compiled_expr));
    }

    for pr in &raw.protect_roles {
        if !defined_roles.contains(pr) {
            return Err(ConfigError::UnknownRef {
                kind: "role_def",
                id: pr.clone(),
            });
        }
    }

    if raw.pnr_rules.len() > 24 {
        return Err(ConfigError::Validation(format!(
            "defense {} has {} pnr_rules (> 24 max)",
            raw.gameplan_id,
            raw.pnr_rules.len()
        )));
    }
    if raw.adaptation_triggers.len() > 8 {
        return Err(ConfigError::Validation(format!(
            "defense {} has {} adaptation_triggers (> 8 max)",
            raw.gameplan_id,
            raw.adaptation_triggers.len()
        )));
    }
    let mut seen_rules = BTreeSet::new();
    let mut pnr_rules = Vec::with_capacity(raw.pnr_rules.len());
    for rr in raw.pnr_rules {
        let rid = PnrRuleId::new(&rr.rule_id)
            .map_err(|e| ConfigError::Validation(format!("invalid rule_id: {e}")))?;
        if !seen_rules.insert(rr.rule_id.clone()) {
            return Err(ConfigError::Validation(format!(
                "duplicate PnrRuleId {} in defense {}",
                rr.rule_id, raw.gameplan_id
            )));
        }
        let predicates = rr
            .predicates
            .into_iter()
            .map(compile_predicate)
            .collect::<Result<Vec<_>, _>>()?;
        pnr_rules.push(CompiledPnrRule {
            rule_id: rid,
            predicates,
            coverage: rr.coverage,
            on_ball_action: rr.on_ball_action,
            help_rule: rr.help_rule,
        });
    }

    let offball_screen_rules = raw
        .offball_screen_rules
        .into_iter()
        .map(|rule| {
            Ok(CompiledOffBallScreenRule {
                style: rule.style,
                predicates: rule
                    .predicates
                    .into_iter()
                    .map(compile_predicate)
                    .collect::<Result<_, _>>()?,
                coverage: rule.coverage,
            })
        })
        .collect::<Result<_, ConfigError>>()?;
    let mut adaptation_triggers = Vec::with_capacity(raw.adaptation_triggers.len());
    for at in raw.adaptation_triggers {
        adaptation_triggers.push(CompiledAdaptationTrigger {
            watch_coverage: at.watch_coverage,
            min_possessions: at.min_possessions,
            prior_weight: at.prior_weight,
            prior_ppp: at.prior_ppp,
            escalate_ppp_threshold: at.escalate_ppp_threshold,
            deescalate_ppp_threshold: at.deescalate_ppp_threshold,
            revert_if_escalated_ppp_exceeds: at.revert_if_escalated_ppp_exceeds,
            revert_min_possessions: at.revert_min_possessions,
            deescalate_min_possessions: at.deescalate_min_possessions,
            threat_absent_three_point_lt: at.threat_absent_three_point_lt,
            cooldown_possessions: at.cooldown_possessions,
            escalate_to_coverage: at.escalate_to_coverage,
        });
    }

    let mut adjustments = Vec::with_capacity(raw.opponent_adjustments.len());
    for adjustment in raw.opponent_adjustments {
        let opponent_team_id = GameplanId::new(&adjustment.opponent_team_id).map_err(|error| {
            ConfigError::Validation(format!(
                "invalid opponent_team_id {}: {error}",
                adjustment.opponent_team_id
            ))
        })?;
        adjustments.push(CompiledOpponentAdjustmentV2 {
            adjustment: adjustment.adjustment,
            opponent_team_id,
            target: adjustment.target,
            strength: adjustment.strength,
        });
    }
    let strategy = CompiledDefenseGameplan {
        gameplan_id,
        base_scheme: raw.base_scheme,
        switch_max_height_diff_cm: raw.switch_max_height_diff_cm,
        help_shrink_level: raw.help_shrink_level,
        role_defs,
        protect_roles: raw.protect_roles,
        hide_on_weakest_shooter: raw.hide_on_weakest_shooter,
        pre_switch_enabled: raw.pre_switch_enabled,
        pre_switch_trigger_radius_m: raw.pre_switch_trigger_radius_m,
        scram_switch_enabled: raw.scram_switch_enabled,
        peel_switch_enabled: raw.peel_switch_enabled,
        pnr_rules,
        offball_screen_rules,
        adaptation_triggers,
        domino_rotation: raw.domino_rotation,
        opponent_adjustments: adjustments,
        lineup_constraints: raw
            .lineup_constraints
            .map(|constraints| CompiledLineupConstraintsV2 {
                min_primary_creators: constraints.min_primary_creators,
                min_spacers: constraints.min_spacers,
                min_point_of_attack: constraints.min_point_of_attack,
                min_rim_protectors: constraints.min_rim_protectors,
                closing_five_small_ball_exempt: constraints.closing_five_small_ball_exempt,
            }),
        closing_lineup_ranks: raw.closing_lineup_ranks,
        stagger_groups: raw.stagger_groups,
        sideline_trap_enabled: raw.sideline_trap_enabled,
        possession_platoons: raw.possession_platoons,
    };
    strategy.validate().map_err(|error| {
        ConfigError::Validation(format!("invalid defense {}: {error}", gameplan_id))
    })?;
    Ok(strategy)
}

fn apply_functional_override(
    player_id: &str,
    height_cm: f64,
    profile: &mut PlayerFunctionalProfile,
    ov: RawFunctionalProfileOverride,
) -> Result<(), ConfigError> {
    let validate_score = |field: &str, v: f64| -> Result<f64, ConfigError> {
        if !v.is_finite() || !(0.0..=100.0).contains(&v) {
            return Err(ConfigError::Validation(format!(
                "player {} functional_profile_override.{}={} out of [0.0, 100.0]",
                player_id, field, v
            )));
        }
        Ok(v)
    };

    if let Some(scores) = ov.scores {
        for (i, v) in scores.into_iter().enumerate() {
            profile.scores[i] = validate_score("scores", v)?;
        }
    }

    let named = [
        ("primary_creator", ov.primary_creator, 0usize),
        ("secondary_handler", ov.secondary_handler, 1),
        ("spacer", ov.spacer, 2),
        ("movement_shooter", ov.movement_shooter, 3),
        ("roll_finisher", ov.roll_finisher, 4),
        ("post_hub", ov.post_hub, 5),
        ("point_of_attack", ov.point_of_attack, 6),
        ("rim_protection", ov.rim_protection, 7),
        ("switchability", ov.switchability, 8),
    ];
    for (name, opt, idx) in named {
        if let Some(v) = opt {
            profile.scores[idx] = validate_score(name, v)?;
        }
    }

    if let Some(mut tiers) = ov.guard_tiers {
        if !tiers.iter().any(|&v| v) {
            tiers[natural_tier(height_cm)] = true;
        }
        profile.guard_tiers = tiers;
    }

    Ok(())
}

pub fn compile_team(
    raw: RawTeamFile,
    ruleset: &RuleSet,
    badge_map: &BTreeMap<String, u16>,
) -> Result<CompiledTeamSnapshot, ConfigError> {
    validate_id_string(&raw.team_id)
        .map_err(|e| ConfigError::Validation(format!("invalid team_id: {e}")))?;

    let max_p = ruleset.roster.max_team_players as usize;
    if raw.players.len() < 5 || raw.players.len() > max_p {
        return Err(ConfigError::Validation(format!(
            "team {} roster count {} not in 5..={max_p}",
            raw.team_id,
            raw.players.len()
        )));
    }

    let primary_handlers = InlinePlayerList::from_slice(&raw.tactics.primary_handlers)
        .map_err(|e| ConfigError::Validation(format!("invalid primary_handlers: {e}")))?;

    let mut players = Vec::with_capacity(raw.players.len());
    let mut seen_pids = BTreeSet::new();
    for rp in raw.players {
        validate_id_string(&rp.player_id)
            .map_err(|e| ConfigError::Validation(format!("invalid player_id: {e}")))?;
        validate_id_string(&rp.display_name)
            .map_err(|e| ConfigError::Validation(format!("invalid display_name: {e}")))?;
        if !seen_pids.insert(rp.player_id.clone()) {
            return Err(ConfigError::Validation(format!(
                "duplicate player_id {}",
                rp.player_id
            )));
        }
        if rp.jersey_number_code > 100 {
            return Err(ConfigError::Validation(format!(
                "jersey_number_code {} > 100",
                rp.jersey_number_code
            )));
        }
        if rp.attributes.values.len() != 38 {
            return Err(ConfigError::Validation(format!(
                "player {} attributes len must be 38, got {}",
                rp.player_id,
                rp.attributes.values.len()
            )));
        }
        let mut arr = [0u8; 38];
        for (i, &v) in rp.attributes.values.iter().enumerate() {
            if v > 99 {
                return Err(ConfigError::Validation(format!(
                    "player {} attr[{i}]={} > 99",
                    rp.player_id, v
                )));
            }
            arr[i] = v;
        }
        let attrs = PlayerAttributes38(arr);
        let mut functional = derive_functional_profile(&rp.physical, &attrs, &rp.tendencies);
        if let Some(ov) = rp.functional_profile_override {
            apply_functional_override(&rp.player_id, rp.physical.height_cm, &mut functional, ov)?;
        }
        let mut badge_indices = Vec::with_capacity(rp.badges.len());
        for bname in rp.badges {
            let idx = badge_map.get(&bname).ok_or(ConfigError::UnknownRef {
                kind: "badge",
                id: bname,
            })?;
            badge_indices.push(*idx);
        }

        players.push(CompiledPlayerSnapshot {
            player_id: rp.player_id,
            display_name: rp.display_name,
            jersey_number_code: rp.jersey_number_code,
            physical: rp.physical,
            attributes: attrs,
            tendencies: rp.tendencies,
            functional,
            badge_indices,
        });
    }

    Ok(CompiledTeamSnapshot {
        team_id: raw.team_id,
        tactics: TeamTacticsConfig {
            pace: raw.tactics.pace,
            transition_push: raw.tactics.transition_push,
            default_spacing: raw.tactics.default_spacing,
            primary_handlers,
            orb_crash_count: raw.tactics.orb_crash_count,
            sag_off_3pt_threshold: raw.tactics.sag_off_3pt_threshold,
            foul_up_three_policy: raw.tactics.foul_up_three_policy,
            matchup_overrides: raw.tactics.matchup_overrides,
            full_court_press_clutch: raw.tactics.full_court_press_clutch,
        },
        players,
    })
}
