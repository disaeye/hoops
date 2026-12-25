//! Multi-roster basketball realism diagnostic checks.
//! The NBA/FIBA statistical target intervals defined here are diagnostic baselines
//! for basketball realism tuning, not PIM architecture invariants.

use hoops_core::{sha256_bytes, MatchInitSpecV2};
use serde::{Deserialize, Serialize};

use crate::realism::{evaluate_realism_batch, evaluate_realism_specs, RealismMetricsReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationDataset {
    Custom,
    Dev,
    Regression,
    Validation,
    Holdout,
}

impl CalibrationDataset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Dev => "dev",
            Self::Regression => "regression",
            Self::Validation => "validation",
            Self::Holdout => "holdout",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "custom" => Some(Self::Custom),
            "dev" => Some(Self::Dev),
            "regression" => Some(Self::Regression),
            "validation" => Some(Self::Validation),
            "holdout" => Some(Self::Holdout),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatasetMatchupSpec {
    pub home_team_id: &'static str,
    pub away_team_id: &'static str,
    pub base_seed: u64,
}

const DEV_MATCHUPS: &[DatasetMatchupSpec] = &[
    DatasetMatchupSpec {
        home_team_id: "boston_five_out",
        away_team_id: "mile_high_hub",
        base_seed: 1001,
    },
    DatasetMatchupSpec {
        home_team_id: "bay_motion_split",
        away_team_id: "twin_towers_grit",
        base_seed: 1002,
    },
];

const REGRESSION_MATCHUPS: &[DatasetMatchupSpec] = &[
    DatasetMatchupSpec {
        home_team_id: "boston_five_out",
        away_team_id: "bay_motion_split",
        base_seed: 2001,
    },
    DatasetMatchupSpec {
        home_team_id: "mile_high_hub",
        away_team_id: "twin_towers_grit",
        base_seed: 2002,
    },
    DatasetMatchupSpec {
        home_team_id: "twin_towers_grit",
        away_team_id: "boston_five_out",
        base_seed: 2003,
    },
    DatasetMatchupSpec {
        home_team_id: "bay_motion_split",
        away_team_id: "mile_high_hub",
        base_seed: 2004,
    },
];

const VALIDATION_MATCHUPS: &[DatasetMatchupSpec] = &[
    DatasetMatchupSpec {
        home_team_id: "boston_five_out",
        away_team_id: "mile_high_hub",
        base_seed: 3001,
    },
    DatasetMatchupSpec {
        home_team_id: "boston_five_out",
        away_team_id: "bay_motion_split",
        base_seed: 3002,
    },
    DatasetMatchupSpec {
        home_team_id: "boston_five_out",
        away_team_id: "twin_towers_grit",
        base_seed: 3003,
    },
    DatasetMatchupSpec {
        home_team_id: "mile_high_hub",
        away_team_id: "bay_motion_split",
        base_seed: 3004,
    },
    DatasetMatchupSpec {
        home_team_id: "mile_high_hub",
        away_team_id: "twin_towers_grit",
        base_seed: 3005,
    },
    DatasetMatchupSpec {
        home_team_id: "bay_motion_split",
        away_team_id: "twin_towers_grit",
        base_seed: 3006,
    },
];

const HOLDOUT_MATCHUPS: &[DatasetMatchupSpec] = &[
    DatasetMatchupSpec {
        home_team_id: "mile_high_hub",
        away_team_id: "boston_five_out",
        base_seed: 9001,
    },
    DatasetMatchupSpec {
        home_team_id: "bay_motion_split",
        away_team_id: "boston_five_out",
        base_seed: 9002,
    },
    DatasetMatchupSpec {
        home_team_id: "twin_towers_grit",
        away_team_id: "boston_five_out",
        base_seed: 9003,
    },
    DatasetMatchupSpec {
        home_team_id: "bay_motion_split",
        away_team_id: "mile_high_hub",
        base_seed: 9004,
    },
    DatasetMatchupSpec {
        home_team_id: "twin_towers_grit",
        away_team_id: "mile_high_hub",
        base_seed: 9005,
    },
    DatasetMatchupSpec {
        home_team_id: "twin_towers_grit",
        away_team_id: "bay_motion_split",
        base_seed: 9006,
    },
];

/// Returns the preset team matchups and disjoint base seeds for a dataset split.
/// Returns an empty slice for [`CalibrationDataset::Custom`].
pub const fn dataset_presets(dataset: CalibrationDataset) -> &'static [DatasetMatchupSpec] {
    match dataset {
        CalibrationDataset::Custom => &[],
        CalibrationDataset::Dev => DEV_MATCHUPS,
        CalibrationDataset::Regression => REGRESSION_MATCHUPS,
        CalibrationDataset::Validation => VALIDATION_MATCHUPS,
        CalibrationDataset::Holdout => HOLDOUT_MATCHUPS,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationReport {
    pub dataset: String,
    pub exp_id: u64,
    pub league: String,
    pub eval_games: usize,
    pub realism: RealismMetricsReport,
    pub within_targets: bool,
    pub failed_checks: Vec<String>,
}

/// Deterministic game_id split helper (`bucket = sha256(game_id:exp_id)[0..8] % 10`).
pub fn assign_split_bucket(game_id: &str, exp_id: u64) -> u64 {
    let mut input = Vec::with_capacity(game_id.len() + 32);
    input.extend_from_slice(game_id.as_bytes());
    input.push(b':');
    input.extend_from_slice(exp_id.to_string().as_bytes());
    let h = sha256_bytes(&input);
    u64::from_le_bytes(h[0..8].try_into().unwrap()) % 10
}

fn check_range(failed: &mut Vec<String>, name: &str, val: f64, lo: f64, hi: f64) {
    if !val.is_finite() || val < lo || val > hi {
        failed.push(format!("{name}={val:.4} outside [{lo:.4}, {hi:.4}]"));
    }
}

fn build_calibration_report(
    dataset: CalibrationDataset,
    league: String,
    is_fiba: bool,
    exp_id: u64,
    games: usize,
    report: RealismMetricsReport,
) -> CalibrationReport {
    let mut failed = Vec::new();
    if games == 0 || report.completed_games != games {
        failed.push(format!(
            "completed_games={}/{}",
            report.completed_games, games
        ));
    }

    if is_fiba {
        check_range(
            &mut failed,
            "avg_total_ppg",
            report.avg_total_ppg,
            66.0,
            112.0,
        );
        check_range(&mut failed, "pace_per_48", report.pace_per_48, 76.0, 114.0);
        check_range(&mut failed, "ortg", report.ortg, 90.0, 128.0);
        check_range(&mut failed, "efg_pct", report.efg_pct, 0.43, 0.62);
        check_range(
            &mut failed,
            "avg_tpa_share",
            report.avg_tpa_share,
            0.20,
            0.55,
        );
        check_range(
            &mut failed,
            "avg_fta_per_fga",
            report.avg_fta_per_fga,
            0.12,
            0.40,
        );
        check_range(&mut failed, "ft_pct", report.ft_pct, 0.62, 0.88);
        check_range(&mut failed, "avg_orb_rate", report.avg_orb_rate, 0.12, 0.38);
        check_range(&mut failed, "avg_tov_rate", report.avg_tov_rate, 0.07, 0.23);
        check_range(&mut failed, "ast_pct", report.ast_pct, 0.38, 0.82);
    } else {
        check_range(
            &mut failed,
            "avg_total_ppg",
            report.avg_total_ppg,
            110.0,
            118.0,
        );
        check_range(&mut failed, "pace_per_48", report.pace_per_48, 96.0, 102.0);
        check_range(&mut failed, "ortg", report.ortg, 96.0, 130.0);
        check_range(&mut failed, "efg_pct", report.efg_pct, 0.52, 0.57);
        check_range(
            &mut failed,
            "avg_tpa_share",
            report.avg_tpa_share,
            0.36,
            0.44,
        );
        check_range(
            &mut failed,
            "avg_fta_per_fga",
            report.avg_fta_per_fga,
            0.23,
            0.30,
        );
        check_range(&mut failed, "ft_pct", report.ft_pct, 0.66, 0.88);
        check_range(&mut failed, "avg_orb_rate", report.avg_orb_rate, 0.22, 0.28);
        check_range(&mut failed, "avg_tov_rate", report.avg_tov_rate, 0.12, 0.16);
        check_range(
            &mut failed,
            "avg_pf_per_team",
            report.avg_pf_per_team,
            17.0,
            21.0,
        );
        check_range(&mut failed, "ast_pct", report.ast_pct, 0.60, 0.66);
    }
    let crowding_limit = if is_fiba { 0.35 } else { 0.03 };
    if !report.crowding_ratio.is_finite() || !(0.0..crowding_limit).contains(&report.crowding_ratio)
    {
        failed.push(format!(
            "crowding_ratio={:.4} outside [0, {crowding_limit:.4})",
            report.crowding_ratio
        ));
    }
    let min_spacing = if is_fiba { 2.0 } else { 2.15 };
    if !report.median_min_off_pair_m.is_finite() || report.median_min_off_pair_m < min_spacing {
        failed.push(format!(
            "median_min_off_pair_m={:.4} below {min_spacing:.2}",
            report.median_min_off_pair_m
        ));
    }

    CalibrationReport {
        dataset: dataset.as_str().to_owned(),
        exp_id,
        league,
        eval_games: games,
        realism: report,
        within_targets: failed.is_empty(),
        failed_checks: failed,
    }
}

pub fn run_calibration_check(
    spec_template: &MatchInitSpecV2,
    exp_id: u64,
    games: usize,
    max_ticks: usize,
) -> CalibrationReport {
    let report =
        evaluate_realism_batch(spec_template, games, spec_template.seed ^ exp_id, max_ticks);
    let is_fiba = spec_template.ruleset.clocks.shot_clock_policy
        == hoops_core::ShotClockResetPolicy::FibaArt29;
    build_calibration_report(
        CalibrationDataset::Custom,
        spec_template.ruleset.rule_id.clone(),
        is_fiba,
        exp_id,
        games,
        report,
    )
}

/// Evaluate a multi-matchup dataset split (each spec already carries its matchup and seed).
pub fn run_calibration_suite(
    dataset: CalibrationDataset,
    specs: &[MatchInitSpecV2],
    exp_id: u64,
    max_ticks: usize,
) -> CalibrationReport {
    let report = evaluate_realism_specs(specs, max_ticks);
    let (league, is_fiba) = specs
        .first()
        .map(|s| {
            (
                s.ruleset.rule_id.clone(),
                s.ruleset.clocks.shot_clock_policy == hoops_core::ShotClockResetPolicy::FibaArt29,
            )
        })
        .unwrap_or_else(|| ("unknown".to_owned(), false));
    build_calibration_report(dataset, league, is_fiba, exp_id, specs.len(), report)
}
