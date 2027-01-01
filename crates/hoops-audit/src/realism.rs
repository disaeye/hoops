use hoops_core::{
    step_with_batch_ai, GameEndReason, GamePhase, GameRecordEventPayload, MatchInitSpecV2,
    SimulationEngine, StepStatus, VecSimSink,
};
use hoops_output::{
    median_f64, min_offensive_pair_distance_m, project_match_analytics, AnalyticsVisibility,
    LiveBoxScoreState,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::shot_mix::{AttemptRecord, ShotMixBreakdown, ShotMixLedger};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealismMetricsReport {
    pub games: usize,
    pub completed_games: usize,
    pub avg_total_ppg: f64,
    pub avg_fga_per_team: f64,
    pub avg_tpa_share: f64,
    pub avg_fta_per_fga: f64,
    pub avg_orb_rate: f64,
    pub avg_tov_rate: f64,
    pub avg_pf_per_team: f64,
    pub pace_per_48: f64,
    pub ortg: f64,
    pub efg_pct: f64,
    pub ft_pct: f64,
    pub ast_pct: f64,
    pub crowding_ratio: f64,
    pub median_min_off_pair_m: f64,
    /// Every counted field-goal attempt tagged with its release context, so the
    /// two long-standing reds (3PA share, assist rate) can be read by mechanism
    /// instead of only as totals.
    pub shot_mix: ShotMixBreakdown,
}

/// Basketball Four Factors turnover percentage: turnovers divided by estimated plays used.
/// Keep this distinct from the possession estimate, which subtracts offensive rebounds.
#[inline]
fn turnover_percentage(fga: f64, fta: f64, turnovers: f64) -> f64 {
    let denominator = (fga + 0.44 * fta + turnovers).max(1.0);
    turnovers / denominator
}

#[cfg(test)]
mod turnover_percentage_tests {
    use super::turnover_percentage;

    #[test]
    fn turnover_percentage_uses_four_factors_plays_denominator() {
        // Basketball-Reference / NBA Four Factors: 1125 / (7018 + .44*2080 + 1125) = .124.
        let expected = 1125.0 / (7018.0 + 0.44 * 2080.0 + 1125.0);
        assert!((turnover_percentage(7018.0, 2080.0, 1125.0) - expected).abs() < 1e-12);
        // ORB belongs in possessions estimation, not the Four Factors TOV% denominator.
        assert_eq!(turnover_percentage(0.0, 0.0, 0.0), 0.0);
    }
}

/// Per-game realism metrics in their NBA / Basketball-Reference definitions.
#[derive(Debug, Default, Clone, PartialEq)]
struct GameSample {
    completed: bool,
    attempts: Vec<AttemptRecord>,
    ppg: f64,
    fga_per_team: f64,
    tpa_share: f64,
    fta_per_fga: f64,
    orb_rate: f64,
    tov_rate: f64,
    pf_per_team: f64,
    pace_per_48: f64,
    ortg: f64,
    efg_pct: f64,
    ft_pct: f64,
    ast_pct: f64,
    crowding_ratio: f64,
    median_min_off_pair_m: f64,
}

/// Both teams' box-score totals plus the per-team efficiency estimates that
/// feed the per-game realism metrics.
struct GameTotals {
    pts: f64,
    fgm: f64,
    fga: f64,
    tpm: f64,
    tpa: f64,
    ftm: f64,
    fta: f64,
    tov: f64,
    ast: f64,
    pf: f64,
    orb: i32,
    drb: i32,
    poss_home: f64,
    poss_away: f64,
    ortg_home: f64,
    ortg_away: f64,
    crowding_home: f64,
    crowding_away: f64,
    live_clock_ds: i64,
    median_min_off_pair_m: f64,
}

/// Per-game realism metrics: per-team averages for points, FGA and fouls;
/// league-style shares for 3PA / FTA / ORB / TOV; pace per 48 minutes of live
/// clock (overtime included); eFG, FT% and AST/FGM.
fn per_game_metrics(t: &GameTotals) -> GameSample {
    let reb_chances = (t.orb + t.drb).max(1) as f64;
    let game_minutes = (t.live_clock_ds.max(0) as f64) / 600.0;
    let avg_poss = 0.5 * (t.poss_home + t.poss_away);
    GameSample {
        completed: false,
        attempts: Vec::new(),
        ppg: t.pts / 2.0,
        fga_per_team: t.fga / 2.0,
        tpa_share: t.tpa / t.fga.max(1.0),
        fta_per_fga: t.fta / t.fga.max(1.0),
        orb_rate: (t.orb as f64) / reb_chances,
        tov_rate: turnover_percentage(t.fga, t.fta, t.tov),
        pf_per_team: t.pf / 2.0,
        pace_per_48: if game_minutes > 0.05 {
            48.0 * avg_poss / game_minutes
        } else {
            0.0
        },
        ortg: 0.5 * (t.ortg_home + t.ortg_away),
        efg_pct: (t.fgm + 0.5 * t.tpm) / t.fga.max(1.0),
        ft_pct: t.ftm / t.fta.max(1.0),
        ast_pct: t.ast / t.fgm.max(1.0),
        crowding_ratio: 0.5 * (t.crowding_home + t.crowding_away),
        median_min_off_pair_m: t.median_min_off_pair_m,
    }
}

pub fn evaluate_realism_batch(
    spec_template: &MatchInitSpecV2,
    games: usize,
    base_seed: u64,
    max_ticks: usize,
) -> RealismMetricsReport {
    let specs: Vec<MatchInitSpecV2> = (0..games)
        .map(|i| {
            let mut spec = spec_template.clone();
            spec.seed = base_seed.wrapping_add(i as u64);
            spec.state_hash_mode = hoops_core::StateHashMode::Disabled;
            spec
        })
        .collect();
    evaluate_realism_specs(&specs, max_ticks)
}

pub fn evaluate_realism_specs(specs: &[MatchInitSpecV2], max_ticks: usize) -> RealismMetricsReport {
    let games = specs.len();
    let per_game: Vec<GameSample> = specs
        .par_iter()
        .map(|spec_in| {
            let mut spec = spec_in.clone();
            spec.state_hash_mode = hoops_core::StateHashMode::Disabled;
            let mut sink = VecSimSink::default();
            let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
            let mut cmds = Vec::new();
            for _ in 0..max_ticks {
                cmds.clear();
                let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
                if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                    break;
                }
            }
            let mut boxs = LiveBoxScoreState::from_init_spec(&spec);
            let mut total_orb = 0i32;
            let mut total_drb = 0i32;
            let mut live_clock_ds: i64 = 0;

            let live_phase = GamePhase::LiveBall as u8;
            let mut pair_dists = Vec::new();
            let mut ledger = ShotMixLedger::default();
            let mut ei = 0usize;
            for f in &sink.public_frames {
                boxs.on_frame(f);
                ledger.on_frame(f);
                if (f.ball_flags & 0x20) != 0 {
                    live_clock_ds += 1;
                }
                if f.game_phase == live_phase && f.possession_side < 2 {
                    if let Some(d) = min_offensive_pair_distance_m(f, f.possession_side as usize) {
                        pair_dists.push(d);
                    }
                }
                while ei < sink.events.len() && sink.events[ei].tick <= f.tick {
                    let ev = &sink.events[ei];
                    boxs.apply_event(ev);
                    ledger.on_event(ev);
                    match ev.payload {
                        GameRecordEventPayload::ReboundSecured {
                            is_offensive,
                            is_deadball_team_reb: 0,
                            ..
                        } => {
                            if is_offensive != 0 {
                                total_orb += 1;
                            } else {
                                total_drb += 1;
                            }
                        }
                        GameRecordEventPayload::ClockAdjusted {
                            delta_game_clock_ds_signed,
                            ..
                        } => {
                            live_clock_ds -= delta_game_clock_ds_signed as i64;
                        }
                        _ => {}
                    }
                    ei += 1;
                }
            }
            while ei < sink.events.len() {
                let ev = &sink.events[ei];
                boxs.apply_event(ev);
                ledger.on_event(ev);
                ei += 1;
            }

            let analytics = project_match_analytics(
                &spec,
                &sink.public_frames,
                None,
                &sink.events,
                AnalyticsVisibility::PostGameFull,
            );

            let mut sample = per_game_metrics(&GameTotals {
                pts: (boxs.home.score_official + boxs.away.score_official) as f64,
                fgm: (boxs.home.fgm + boxs.away.fgm) as f64,
                fga: (boxs.home.fga + boxs.away.fga) as f64,
                tpm: (boxs.home.tpm + boxs.away.tpm) as f64,
                tpa: (boxs.home.tpa + boxs.away.tpa) as f64,
                ftm: (boxs.home.ftm + boxs.away.ftm) as f64,
                fta: (boxs.home.fta + boxs.away.fta) as f64,
                tov: (boxs.home.tov + boxs.away.tov) as f64,
                ast: (boxs.home.ast + boxs.away.ast) as f64,
                pf: (boxs.home.pf + boxs.away.pf) as f64,
                orb: total_orb,
                drb: total_drb,
                poss_home: analytics.home_efficiency.possessions,
                poss_away: analytics.away_efficiency.possessions,
                ortg_home: analytics.home_efficiency.ortg,
                ortg_away: analytics.away_efficiency.ortg,
                crowding_home: analytics.home_efficiency.crowding_ratio,
                crowding_away: analytics.away_efficiency.crowding_ratio,
                live_clock_ds,
                median_min_off_pair_m: median_f64(&pair_dists),
            });
            sample.completed = eng.state.end_reason == Some(GameEndReason::Normal);
            sample.attempts = ledger.finish();
            sample
        })
        .collect();

    let n = per_game.len().max(1) as f64;
    RealismMetricsReport {
        games,
        completed_games: per_game.iter().filter(|x| x.completed).count(),
        avg_total_ppg: per_game.iter().map(|x| x.ppg).sum::<f64>() / n,
        avg_fga_per_team: per_game.iter().map(|x| x.fga_per_team).sum::<f64>() / n,
        avg_tpa_share: per_game.iter().map(|x| x.tpa_share).sum::<f64>() / n,
        avg_fta_per_fga: per_game.iter().map(|x| x.fta_per_fga).sum::<f64>() / n,
        avg_orb_rate: per_game.iter().map(|x| x.orb_rate).sum::<f64>() / n,
        avg_tov_rate: per_game.iter().map(|x| x.tov_rate).sum::<f64>() / n,
        avg_pf_per_team: per_game.iter().map(|x| x.pf_per_team).sum::<f64>() / n,
        pace_per_48: per_game.iter().map(|x| x.pace_per_48).sum::<f64>() / n,
        ortg: per_game.iter().map(|x| x.ortg).sum::<f64>() / n,
        efg_pct: per_game.iter().map(|x| x.efg_pct).sum::<f64>() / n,
        ft_pct: per_game.iter().map(|x| x.ft_pct).sum::<f64>() / n,
        ast_pct: per_game.iter().map(|x| x.ast_pct).sum::<f64>() / n,
        crowding_ratio: per_game.iter().map(|x| x.crowding_ratio).sum::<f64>() / n,
        median_min_off_pair_m: per_game
            .iter()
            .map(|x| x.median_min_off_pair_m)
            .sum::<f64>()
            / n,
        shot_mix: ShotMixBreakdown::aggregate(per_game.iter().flat_map(|g| g.attempts.iter())),
    }
}

#[cfg(test)]
mod per_game_metrics_tests {
    use super::{per_game_metrics, GameTotals};

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// Both teams' totals for a game with 110 points per team.
    fn totals() -> GameTotals {
        GameTotals {
            pts: 220.0,
            fgm: 80.0,
            fga: 180.0,
            tpm: 24.0,
            tpa: 70.0,
            ftm: 36.0,
            fta: 48.0,
            tov: 28.0,
            ast: 50.0,
            pf: 40.0,
            orb: 20,
            drb: 60,
            // Per team: FGA + 0.44·FTA − ORB + TOV = 90 + 10.56 − 10 + 14.
            poss_home: 104.56,
            poss_away: 104.56,
            ortg_home: 100.0 * 110.0 / 104.56,
            ortg_away: 100.0 * 110.0 / 104.56,
            crowding_home: 0.02,
            crowding_away: 0.04,
            live_clock_ds: 28_800,
            median_min_off_pair_m: 2.5,
        }
    }

    #[test]
    fn per_game_metrics_follow_the_nba_definitions() {
        let m = per_game_metrics(&totals());
        assert!(!m.completed, "completion is stamped by the caller");
        assert!(close(m.ppg, 110.0));
        assert!(close(m.fga_per_team, 90.0));
        assert!(close(m.tpa_share, 70.0 / 180.0));
        assert!(close(m.fta_per_fga, 48.0 / 180.0));
        assert!(close(m.orb_rate, 20.0 / 80.0));
        // Four Factors: TOV / (FGA + 0.44·FTA + TOV).
        assert!(close(m.tov_rate, 28.0 / (180.0 + 0.44 * 48.0 + 28.0)));
        assert!(close(m.pf_per_team, 20.0));
        // Pace is per 48 minutes of live clock: 48 · 104.56 / 48.
        assert!(close(m.pace_per_48, 104.56));
        assert!(close(m.ortg, 100.0 * 110.0 / 104.56));
        assert!(close(m.efg_pct, (80.0 + 0.5 * 24.0) / 180.0));
        assert!(close(m.ft_pct, 0.75));
        assert!(close(m.ast_pct, 50.0 / 80.0));
        assert!(close(m.crowding_ratio, 0.03));
        assert!(close(m.median_min_off_pair_m, 2.5));
    }

    #[test]
    fn pace_normalises_an_overtime_game_to_48_minutes() {
        let mut ot = totals();
        ot.live_clock_ds = 31_800; // 53.0 minutes
        let m = per_game_metrics(&ot);
        assert!(close(m.pace_per_48, 48.0 * 104.56 / 53.0));
        assert!(
            m.pace_per_48 < 104.56,
            "overtime minutes dilute per-48 pace"
        );
        let mut dead = totals();
        dead.live_clock_ds = 0;
        assert_eq!(per_game_metrics(&dead).pace_per_48, 0.0);
        let mut no_rebounds = totals();
        no_rebounds.orb = 0;
        no_rebounds.drb = 0;
        assert_eq!(per_game_metrics(&no_rebounds).orb_rate, 0.0);
    }
}
