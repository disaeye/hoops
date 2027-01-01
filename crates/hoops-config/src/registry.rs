use std::collections::{BTreeMap, BTreeSet};

use hoops_core::EngineTunables;
use serde::{Deserialize, Serialize};

use crate::error::ConfigError;

/// Current baseline cap on active (`status != deprecated_dead`) Class D parameters.
/// Governance invariant: this cap may only decrease over time, never increase.
pub const MAX_ACTIVE_CLASS_D_CAP: usize = 12;

fn default_registry_schema_version() -> u16 {
    1
}

fn default_max_active_class_d() -> usize {
    MAX_ACTIVE_CLASS_D_CAP
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ParamClass {
    Meta,
    A,
    B,
    C,
    D,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParamStatus {
    Active,
    ActiveSunset,
    DeprecatedDead,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ParamBounds {
    Scalar([f64; 2]),
    Array(Vec<[f64; 2]>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ParamValue {
    Scalar(f64),
    Array(Vec<f64>),
}

impl ParamValue {
    fn scalar_count(&self) -> usize {
        match self {
            Self::Scalar(_) => 1,
            Self::Array(values) => values.len(),
        }
    }

    fn matches_exact(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalar(a), Self::Scalar(b)) => a.to_bits() == b.to_bits(),
            (Self::Array(a), Self::Array(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(x, y)| x.to_bits() == y.to_bits())
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParamRegistryEntry {
    pub key: String,
    pub class: ParamClass,
    pub status: ParamStatus,
    pub owner: String,
    pub unit: String,
    pub bounds: ParamBounds,
    pub tunable_in_g3: bool,
    pub prohibited_usage: String,
    pub rationale: String,
    /// Optional historical Wire v2 frozen value for `deprecated_dead` parameters
    /// whose `configs/tunables/default_v1.toml` baseline predates deprecation and
    /// differs from `EngineTunables::default()`.
    #[serde(default)]
    pub frozen_value: Option<ParamValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParamRegistryFile {
    #[serde(default = "default_registry_schema_version")]
    pub registry_schema_version: u16,
    #[serde(default = "default_max_active_class_d")]
    pub max_active_class_d: usize,
    pub param: Vec<ParamRegistryEntry>,
}

fn u8_arr<const N: usize>(vals: [u8; N]) -> ParamValue {
    ParamValue::Array(vals.into_iter().map(f64::from).collect())
}

fn u16_arr<const N: usize>(vals: [u16; N]) -> ParamValue {
    ParamValue::Array(vals.into_iter().map(f64::from).collect())
}

fn f64_arr<const N: usize>(vals: [f64; N]) -> ParamValue {
    ParamValue::Array(vals.to_vec())
}

/// Extract all 117 keys (173 scalars) from `EngineTunables` directly, preserving
/// non-finite values (`NaN`/`inf`) so governance checks can reject them cleanly.
pub fn extract_tunables_entries(t: &EngineTunables) -> Vec<(&'static str, ParamValue)> {
    let entries = vec![
        (
            "tunables_schema_version",
            ParamValue::Scalar(f64::from(t.tunables_schema_version)),
        ),
        (
            "max_offball_speed_min_max_m_s",
            f64_arr(t.physics.max_offball_speed_min_max_m_s),
        ),
        (
            "burst_drain_speed_trigger_u",
            ParamValue::Scalar(t.stamina.burst_drain_speed_trigger_u),
        ),
        (
            "burst_drain_speed_offset_u",
            ParamValue::Scalar(t.stamina.burst_drain_speed_offset_u),
        ),
        (
            "burst_drain_speed_coeff",
            ParamValue::Scalar(t.stamina.burst_drain_speed_coeff),
        ),
        (
            "burst_drain_contact_coeff",
            ParamValue::Scalar(t.stamina.burst_drain_contact_coeff),
        ),
        (
            "burst_recovery_rate",
            ParamValue::Scalar(t.stamina.burst_recovery_rate),
        ),
        (
            "stamina_factor_base",
            ParamValue::Scalar(t.stamina.stamina_factor_base),
        ),
        (
            "stamina_factor_slope",
            ParamValue::Scalar(t.stamina.stamina_factor_slope),
        ),
        (
            "cum_stamina_base_drain_per_live_tick",
            ParamValue::Scalar(t.stamina.cum_stamina_base_drain_per_live_tick),
        ),
        (
            "cum_stamina_burst_load_coeff",
            ParamValue::Scalar(t.stamina.cum_stamina_burst_load_coeff),
        ),
        (
            "bench_stamina_recovery_per_live_tick",
            ParamValue::Scalar(t.stamina.bench_stamina_recovery_per_live_tick),
        ),
        (
            "timeout_stamina_recovery",
            ParamValue::Scalar(t.stamina.timeout_stamina_recovery),
        ),
        (
            "period_break_stamina_recovery",
            ParamValue::Scalar(t.stamina.period_break_stamina_recovery),
        ),
        (
            "halftime_stamina_recovery",
            ParamValue::Scalar(t.stamina.halftime_stamina_recovery),
        ),
        (
            "fatigue_penalty_threshold",
            ParamValue::Scalar(t.stamina.fatigue_penalty_threshold),
        ),
        (
            "fatigue_penalty_exponent",
            ParamValue::Scalar(t.stamina.fatigue_penalty_exponent),
        ),
        (
            "rhythm_logit_cap",
            ParamValue::Scalar(t.resolution.rhythm_logit_cap),
        ),
        (
            "timeout_momentum_decay_ratio",
            ParamValue::Scalar(t.resolution.timeout_momentum_decay_ratio),
        ),
        (
            "help_reaction_delay_min_max_ds",
            u16_arr(t.physics.help_reaction_delay_min_max_ds),
        ),
        (
            "injury_base_prob",
            ParamValue::Scalar(t.stamina.injury_base_prob),
        ),
        (
            "pace_tempo_scale",
            ParamValue::Scalar(t.decision.pace_tempo_scale),
        ),
        (
            "transition_push_scale",
            ParamValue::Scalar(t.decision.transition_push_scale),
        ),
        ("shot_zone_bias_3", f64_arr(t.resolution.shot_zone_bias_3)),
        (
            "shot_alpha_zone",
            ParamValue::Scalar(t.resolution.shot_alpha_zone),
        ),
        (
            "shot_alpha_style",
            ParamValue::Scalar(t.resolution.shot_alpha_style),
        ),
        (
            "shot_alpha_range",
            ParamValue::Scalar(t.resolution.shot_alpha_range),
        ),
        (
            "shot_alpha_contest",
            ParamValue::Scalar(t.resolution.shot_alpha_contest),
        ),
        (
            "shot_contest_attr_relief",
            ParamValue::Scalar(t.resolution.shot_contest_attr_relief),
        ),
        (
            "shot_alpha_fatigue",
            ParamValue::Scalar(t.resolution.shot_alpha_fatigue),
        ),
        (
            "shot_alpha_rhythm",
            ParamValue::Scalar(t.resolution.shot_alpha_rhythm),
        ),
        (
            "bank_make_max_prob",
            ParamValue::Scalar(t.resolution.bank_make_max_prob),
        ),
        ("swish_base", ParamValue::Scalar(t.resolution.swish_base)),
        (
            "swish_contest_slope",
            ParamValue::Scalar(t.resolution.swish_contest_slope),
        ),
        (
            "swish_zone_attr_coeff",
            ParamValue::Scalar(t.resolution.swish_zone_attr_coeff),
        ),
        (
            "swish_prob_min_max",
            f64_arr(t.resolution.swish_prob_min_max),
        ),
        (
            "airball_base",
            ParamValue::Scalar(t.resolution.airball_base),
        ),
        (
            "airball_contest_coeff",
            ParamValue::Scalar(t.resolution.airball_contest_coeff),
        ),
        (
            "airball_range_coeff",
            ParamValue::Scalar(t.resolution.airball_range_coeff),
        ),
        (
            "airball_attr_relief_coeff",
            ParamValue::Scalar(t.resolution.airball_attr_relief_coeff),
        ),
        (
            "airball_prob_min_max",
            f64_arr(t.resolution.airball_prob_min_max),
        ),
        (
            "backboard_only_miss_max_prob",
            ParamValue::Scalar(t.resolution.backboard_only_miss_max_prob),
        ),
        (
            "bank_miss_max_prob",
            ParamValue::Scalar(t.resolution.bank_miss_max_prob),
        ),
        (
            "rebound_sigma_m",
            ParamValue::Scalar(t.resolution.rebound_sigma_m),
        ),
        (
            "boxout_disadvantage_factor",
            ParamValue::Scalar(t.resolution.boxout_disadvantage_factor),
        ),
        (
            "rebound_attr_weights",
            f64_arr(t.resolution.rebound_attr_weights),
        ),
        (
            "rebound_fatigue_penalty_coeff",
            ParamValue::Scalar(t.resolution.rebound_fatigue_penalty_coeff),
        ),
        (
            "rebound_tip_continue_prob",
            ParamValue::Scalar(t.resolution.rebound_tip_continue_prob),
        ),
        (
            "shooting_foul_contact_base",
            ParamValue::Scalar(t.referee.shooting_foul_contact_base),
        ),
        (
            "reach_foul_contact_base",
            ParamValue::Scalar(t.referee.reach_foul_contact_base),
        ),
        (
            "charge_block_contact_scale",
            ParamValue::Scalar(t.referee.charge_block_contact_scale),
        ),
        ("pass_speed_min_max", f64_arr(t.physics.pass_speed_min_max)),
        (
            "pass_intercept_cone_rad",
            ParamValue::Scalar(t.physics.pass_intercept_cone_rad),
        ),
        (
            "steal_hazard_base",
            ParamValue::Scalar(t.resolution.steal_hazard_base),
        ),
        (
            "gathered_steal_hazard_mult",
            ParamValue::Scalar(t.resolution.gathered_steal_hazard_mult),
        ),
        (
            "hustle_loose_ball_scale",
            ParamValue::Scalar(t.resolution.hustle_loose_ball_scale),
        ),
        (
            "decision_softmax_temp_base",
            ParamValue::Scalar(t.decision.decision_softmax_temp_base),
        ),
        (
            "shot_release_duration_ds",
            ParamValue::Scalar(f64::from(t.physics.shot_release_duration_ds)),
        ),
        (
            "wp_avg_poss_ds",
            ParamValue::Scalar(t.decision.wp_avg_poss_ds),
        ),
        (
            "wp_first_poss_ev",
            ParamValue::Scalar(t.decision.wp_first_poss_ev),
        ),
        (
            "wp_first_poss_var",
            ParamValue::Scalar(t.decision.wp_first_poss_var),
        ),
        (
            "wp_pair_variance",
            ParamValue::Scalar(t.decision.wp_pair_variance),
        ),
        ("wp_floor_var", ParamValue::Scalar(t.decision.wp_floor_var)),
        (
            "wp_alpha_first_03s_scale",
            ParamValue::Scalar(t.decision.wp_alpha_first_03s_scale),
        ),
        (
            "wp_alpha_first_03s_max_abs_diff",
            ParamValue::Scalar(f64::from(t.decision.wp_alpha_first_03s_max_abs_diff)),
        ),
        (
            "wp_alpha_first_ramp_ds_and_floor",
            f64_arr(t.decision.wp_alpha_first_ramp_ds_and_floor),
        ),
        (
            "wp_kill_var_ramp_ds_and_floor",
            f64_arr(t.decision.wp_kill_var_ramp_ds_and_floor),
        ),
        (
            "wp_prune_delta",
            ParamValue::Scalar(t.decision.wp_prune_delta),
        ),
        (
            "wp_mode_max_game_clock_ds",
            ParamValue::Scalar(f64::from(t.decision.wp_mode_max_game_clock_ds)),
        ),
        (
            "wp_mode_max_abs_score_diff",
            ParamValue::Scalar(f64::from(t.decision.wp_mode_max_abs_score_diff)),
        ),
        (
            "wp_argmax_clock_threshold_ds",
            ParamValue::Scalar(f64::from(t.decision.wp_argmax_clock_threshold_ds)),
        ),
        (
            "hold_min_shot_clock_ds",
            ParamValue::Scalar(f64::from(t.decision.hold_min_shot_clock_ds)),
        ),
        (
            "hold_eval_horizon_ds",
            ParamValue::Scalar(f64::from(t.decision.hold_eval_horizon_ds)),
        ),
        (
            "hold_reeval_interval_ds",
            ParamValue::Scalar(f64::from(t.decision.hold_reeval_interval_ds)),
        ),
        (
            "epv_halfcourt_base",
            ParamValue::Scalar(t.decision.epv_halfcourt_base),
        ),
        (
            "epv_hold_clock_params",
            f64_arr(t.decision.epv_hold_clock_params),
        ),
        (
            "epv_gamma_extra",
            ParamValue::Scalar(t.decision.epv_gamma_extra),
        ),
        (
            "epv_extra_pass_min_rem_shot_ds",
            ParamValue::Scalar(f64::from(t.decision.epv_extra_pass_min_rem_shot_ds)),
        ),
        (
            "epv_pivot_delay_cost",
            ParamValue::Scalar(t.decision.epv_pivot_delay_cost),
        ),
        (
            "epv_play_base_scale",
            ParamValue::Scalar(t.decision.epv_play_base_scale),
        ),
        (
            "epv_play_decay_min",
            ParamValue::Scalar(t.decision.epv_play_decay_min),
        ),
        (
            "epv_role_fit_beta",
            ParamValue::Scalar(t.decision.epv_role_fit_beta),
        ),
        (
            "epv_tendency_bias_cap",
            ParamValue::Scalar(t.decision.epv_tendency_bias_cap),
        ),
        ("epv_putback", ParamValue::Scalar(t.decision.epv_putback)),
        (
            "epv_opp_transition",
            ParamValue::Scalar(t.decision.epv_opp_transition),
        ),
        (
            "epv_opp_halfcourt",
            ParamValue::Scalar(t.decision.epv_opp_halfcourt),
        ),
        (
            "drive_eval_horizon_ds",
            ParamValue::Scalar(f64::from(t.decision.drive_eval_horizon_ds)),
        ),
        (
            "pivot_action_duration_ds",
            ParamValue::Scalar(f64::from(t.physics.pivot_action_duration_ds)),
        ),
        (
            "follow_play_min_shot_clock_ds",
            ParamValue::Scalar(f64::from(t.decision.follow_play_min_shot_clock_ds)),
        ),
        (
            "epv_hold_horizon_ds",
            ParamValue::Scalar(f64::from(t.decision.epv_hold_horizon_ds)),
        ),
        (
            "epv_bad_shot_iq_penalty_scale",
            ParamValue::Scalar(t.decision.epv_bad_shot_iq_penalty_scale),
        ),
        (
            "epv_urgent_shot_clock_ds",
            ParamValue::Scalar(f64::from(t.decision.epv_urgent_shot_clock_ds)),
        ),
        (
            "epv_urgent_shot_bonus_max",
            ParamValue::Scalar(t.decision.epv_urgent_shot_bonus_max),
        ),
        (
            "spacing_field_params",
            f64_arr(t.decision.spacing_field_params),
        ),
        (
            "backdoor_cut_overplay_dist_m",
            ParamValue::Scalar(t.decision.backdoor_cut_overplay_dist_m),
        ),
        (
            "help_alpha_strong",
            ParamValue::Scalar(t.decision.help_alpha_strong),
        ),
        (
            "d_pen_norm_speed_m_s",
            ParamValue::Scalar(t.decision.d_pen_norm_speed_m_s),
        ),
        ("b_beat_params", f64_arr(t.decision.b_beat_params)),
        ("d_pen_weights", f64_arr(t.decision.d_pen_weights)),
        ("lambda_help_params", f64_arr(t.decision.lambda_help_params)),
        (
            "referee_base_error_rate",
            ParamValue::Scalar(t.referee.referee_base_error_rate),
        ),
        (
            "home_whistle_bias",
            ParamValue::Scalar(t.referee.home_whistle_bias),
        ),
        (
            "sym_perturbation_sigma",
            ParamValue::Scalar(t.referee.sym_perturbation_sigma),
        ),
        (
            "rotation_p0_stint_lock_live_ticks",
            ParamValue::Scalar(f64::from(t.coach.rotation_p0_stint_lock_live_ticks)),
        ),
        (
            "rotation_foul_trouble_nba_q1_h1_q3",
            u8_arr(t.coach.rotation_foul_trouble_nba_q1_h1_q3),
        ),
        (
            "rotation_foul_trouble_fiba_q1_h1_q3",
            u8_arr(t.coach.rotation_foul_trouble_fiba_q1_h1_q3),
        ),
        (
            "rotation_foul_unlock_q4_clock_ds",
            ParamValue::Scalar(f64::from(t.coach.rotation_foul_unlock_q4_clock_ds)),
        ),
        (
            "rotation_sub_out_stamina",
            ParamValue::Scalar(t.coach.rotation_sub_out_stamina),
        ),
        (
            "rotation_sub_in_stamina",
            ParamValue::Scalar(t.coach.rotation_sub_in_stamina),
        ),
        (
            "garbage_time_abs_diff_and_clock_ds",
            u16_arr(t.coach.garbage_time_abs_diff_and_clock_ds),
        ),
        (
            "intentional_foul_deficit_min_max",
            u8_arr(t.coach.intentional_foul_deficit_min_max),
        ),
        (
            "intentional_foul_clock_margin_ds",
            ParamValue::Scalar(f64::from(t.coach.intentional_foul_clock_margin_ds)),
        ),
        (
            "foul_up_three_max_clock_ds",
            ParamValue::Scalar(f64::from(t.coach.foul_up_three_max_clock_ds)),
        ),
        ("locomotion_params", f64_arr(t.physics.locomotion_params)),
        ("contact_params", f64_arr(t.physics.contact_params)),
        ("shot_windup_params", f64_arr(t.physics.shot_windup_params)),
        ("ball_ground_params", f64_arr(t.physics.ball_ground_params)),
    ];

    debug_assert_eq!(entries.len(), EngineTunables::FIELD_COUNT);
    debug_assert_eq!(
        entries.iter().map(|(_, v)| v.scalar_count()).sum::<usize>(),
        EngineTunables::SCALAR_COUNT
    );
    entries
}

fn validate_bound_pair(key: &str, idx: Option<usize>, pair: [f64; 2]) -> Result<(), ConfigError> {
    let [min, max] = pair;
    if !min.is_finite() || !max.is_finite() || min > max {
        let loc = match idx {
            Some(i) => format!("{key}[{i}]"),
            None => key.to_owned(),
        };
        return Err(ConfigError::Validation(format!(
            "param_registry invalid bounds [{min}, {max}] for {loc}"
        )));
    }
    Ok(())
}

fn validate_value_against_bounds(
    key: &str,
    value: &ParamValue,
    bounds: &ParamBounds,
) -> Result<(), ConfigError> {
    match (value, bounds) {
        (ParamValue::Scalar(v), ParamBounds::Scalar([min, max])) => {
            validate_bound_pair(key, None, [*min, *max])?;
            if !v.is_finite() {
                return Err(ConfigError::Validation(format!(
                    "tunable '{key}' has non-finite value {v}"
                )));
            }
            if !(*min..=*max).contains(v) {
                return Err(ConfigError::Validation(format!(
                    "tunable '{key}' value {v} outside registered bounds [{min}, {max}]"
                )));
            }
            Ok(())
        }
        (ParamValue::Array(vals), ParamBounds::Array(bound_list)) => {
            if vals.len() != bound_list.len() {
                return Err(ConfigError::Validation(format!(
                    "param_registry bounds length {} does not match tunable '{key}' array length {}",
                    bound_list.len(),
                    vals.len()
                )));
            }
            for (idx, (v, &[min, max])) in vals.iter().zip(bound_list.iter()).enumerate() {
                validate_bound_pair(key, Some(idx), [min, max])?;
                if !v.is_finite() {
                    return Err(ConfigError::Validation(format!(
                        "tunable '{key}[{idx}]' has non-finite value {v}"
                    )));
                }
                if !(min..=max).contains(v) {
                    return Err(ConfigError::Validation(format!(
                        "tunable '{key}[{idx}]' value {v} outside registered bounds [{min}, {max}]"
                    )));
                }
            }
            Ok(())
        }
        _ => Err(ConfigError::Validation(format!(
            "param_registry bounds shape does not match tunable '{key}' value shape"
        ))),
    }
}

/// Validate `EngineTunables` against the authoritative `ParamRegistryFile`:
/// 1. 1-to-1 key completeness (all 117 keys registered exactly once, zero missing/extra).
/// 2. Full finiteness and bounds check across all 173 scalars.
/// 3. Dead-parameter freeze check (`status = "deprecated_dead"` must remain frozen at
///    `EngineTunables::default()` or its explicitly pinned historical `frozen_value`).
/// 4. Active Class D cap guardrail (`class == D && status != deprecated_dead` count <= 12).
pub fn validate_tunables_with_registry(
    tunables: &EngineTunables,
    registry: &ParamRegistryFile,
) -> Result<(), ConfigError> {
    if registry.registry_schema_version != 1 {
        return Err(ConfigError::Validation(format!(
            "unsupported param_registry schema version {}",
            registry.registry_schema_version
        )));
    }
    if registry.max_active_class_d > MAX_ACTIVE_CLASS_D_CAP {
        return Err(ConfigError::Validation(format!(
            "param_registry max_active_class_d {} exceeds baseline cap {MAX_ACTIVE_CLASS_D_CAP}",
            registry.max_active_class_d
        )));
    }

    let actual_entries = extract_tunables_entries(tunables);
    let actual_map: BTreeMap<&str, ParamValue> = actual_entries.into_iter().collect();
    let default_map: BTreeMap<&str, ParamValue> =
        extract_tunables_entries(&EngineTunables::default())
            .into_iter()
            .collect();

    let mut seen_keys = BTreeSet::new();
    let mut active_class_d_count = 0usize;

    for entry in &registry.param {
        if !seen_keys.insert(entry.key.as_str()) {
            return Err(ConfigError::Validation(format!(
                "param_registry duplicate entry for key '{}'",
                entry.key
            )));
        }

        let Some(actual_value) = actual_map.get(entry.key.as_str()) else {
            return Err(ConfigError::Validation(format!(
                "param_registry contains unknown tunable key '{}'",
                entry.key
            )));
        };

        if entry.owner.trim().is_empty()
            || entry.unit.trim().is_empty()
            || entry.prohibited_usage.trim().is_empty()
            || entry.rationale.trim().is_empty()
        {
            return Err(ConfigError::Validation(format!(
                "param_registry entry '{}' must specify non-empty owner, unit, prohibited_usage, and rationale",
                entry.key
            )));
        }

        if matches!(
            entry.class,
            ParamClass::Meta | ParamClass::A | ParamClass::D
        ) && entry.tunable_in_g3
        {
            return Err(ConfigError::Validation(format!(
                "param_registry entry '{}' of class {:?} cannot set tunable_in_g3 = true",
                entry.key, entry.class
            )));
        }

        // 2. Full finiteness and bounds check for every scalar in this entry.
        validate_value_against_bounds(&entry.key, actual_value, &entry.bounds)?;

        // 3. Dead-parameter freeze check.
        if entry.status == ParamStatus::DeprecatedDead {
            let default_value = default_map.get(entry.key.as_str()).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "internal error: missing default value for '{}'",
                    entry.key
                ))
            })?;
            let is_frozen_ok = match &entry.frozen_value {
                Some(pinned) => {
                    actual_value.matches_exact(pinned) || actual_value.matches_exact(default_value)
                }
                None => actual_value.matches_exact(default_value),
            };
            if !is_frozen_ok {
                return Err(ConfigError::Validation(format!(
                    "deprecated_dead tunable '{}' was modified from its frozen value (actual: {:?}, default: {:?}, pinned: {:?})",
                    entry.key, actual_value, default_value, entry.frozen_value
                )));
            }
        } else if entry.class == ParamClass::D {
            active_class_d_count += 1;
        }
    }

    // 1. Check for any EngineTunables key missing from the registry.
    let missing: Vec<&str> = actual_map
        .keys()
        .copied()
        .filter(|k| !seen_keys.contains(k))
        .collect();
    if !missing.is_empty() {
        return Err(ConfigError::Validation(format!(
            "param_registry missing {} tunable key(s): {}",
            missing.len(),
            missing.join(", ")
        )));
    }

    // 4. Active Class D cap guardrail (only decrease, never increase).
    let effective_cap = registry.max_active_class_d.min(MAX_ACTIVE_CLASS_D_CAP);
    if active_class_d_count > effective_cap {
        return Err(ConfigError::Validation(format!(
            "active Class D parameter count {active_class_d_count} exceeds cap {effective_cap}"
        )));
    }

    Ok(())
}
