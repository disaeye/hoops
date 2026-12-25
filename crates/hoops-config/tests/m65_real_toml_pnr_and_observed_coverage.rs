//! M65.1 / M65.2 真实 TOML 集成验证：
//! 1. 加载真实 `configs/defenses/drop_base.toml`，不清空谓词，仅修改持球人公开三分属性或对位身高差，
//!    验证三条真实规则（`ice_side_drop` / `switch_like_size` / `high_show_elite_shooter`）的
//!    `coverage`、`on_ball_action`、`help_rule` 全部按顺序命中；
//! 2. 真实 1200-tick 对阵（`boston_five_out` vs `mile_high_hub`, seed 42）验证：
//!    - `intent.observed_coverage` 由实时 `WorldBelief` 自然回写（非 0）；
//!    - `possession_id` 幂等门生效，自适应回合计数不大于实际防守回合数。

use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::config_ir::AttrIdx;
use hoops_core::enums::PnrCoverageKind;
use hoops_core::tactics::{resolve_pnr_coverage, PnrEvalContext};
use hoops_core::*;

fn load_real_spec(seed: u64, home: &str, away: &str) -> MatchInitSpecV2 {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&root).expect("load configs");
    bundle
        .build_match_init_spec("nba", home, away, seed, StateHashMode::PerTickRolling)
        .expect("build MatchInitSpecV2")
}

#[test]
fn m65_1_real_drop_base_toml_branches_on_handler_3pt_and_height_diff() {
    let spec = load_real_spec(42, "boston_five_out", "mile_high_hub");
    let drop_gp = spec
        .defenses
        .iter()
        .find(|gp| gp.gameplan_id.as_str() == "drop_base")
        .expect("drop_base gameplan compiled from configs/defenses/drop_base.toml");

    let mut handler = spec.home_team.players[0].clone();
    let screener = spec.home_team.players[4].clone();
    let screener_def = spec.away_team.players[4].clone();
    let adaptive = AdaptiveCoverageState::default();

    // 分支 1：持球人三分 < 91 -> 命中 rule 0 (ice_side_drop: Drop, on_ball_action=0, help_rule=0)
    handler.attributes[AttrIdx::ThreePoint] = 84;
    let ctx1 = PnrEvalContext {
        handler: &handler,
        screener: &screener,
        screener_def: &screener_def,
        matchup_height_diff_cm: 18.0,
        shot_clock_ds: 160.0,
        game_clock_ds: 5000.0,
        score_diff: 0.0,
        defender_fouls: 1.0,
    };
    let (cov1, idx1) = resolve_pnr_coverage(drop_gp, None, &adaptive, &ctx1);
    assert_eq!(cov1, PnrCoverageKind::Drop);
    assert_eq!(idx1, 0);
    assert_eq!(drop_gp.pnr_rules[0].on_ball_action, 0);
    assert_eq!(drop_gp.pnr_rules[0].help_rule, 0);

    // 分支 2：仅将持球人三分提到 >= 91 且身高差 <= 8cm -> 命中 rule 1 (switch_like_size: Switch)
    let mut handler_elite = handler.clone();
    handler_elite.attributes[AttrIdx::ThreePoint] = 93;
    let ctx2 = PnrEvalContext {
        handler: &handler_elite,
        matchup_height_diff_cm: 6.0,
        ..ctx1
    };
    let (cov2, idx2) = resolve_pnr_coverage(drop_gp, None, &adaptive, &ctx2);
    assert_eq!(cov2, PnrCoverageKind::Switch);
    assert_eq!(idx2, 1);
    assert_eq!(drop_gp.pnr_rules[1].on_ball_action, 1);
    assert_eq!(drop_gp.pnr_rules[1].help_rule, 0);

    // 分支 3：保持持球人三分 >= 91，仅将身高差拉大到 18cm -> 命中 rule 2 (high_show_elite_shooter: HighShowAndRecover)
    let ctx3 = PnrEvalContext {
        handler: &handler_elite,
        matchup_height_diff_cm: 18.0,
        ..ctx1
    };
    let (cov3, idx3) = resolve_pnr_coverage(drop_gp, None, &adaptive, &ctx3);
    assert_eq!(cov3, PnrCoverageKind::HighShowAndRecover);
    assert_eq!(idx3, 2);
    assert_eq!(drop_gp.pnr_rules[2].on_ball_action, 1);
    assert_eq!(drop_gp.pnr_rules[2].help_rule, 1);
}

#[test]
fn m65_1_real_match_populates_observed_coverage_from_world_belief_and_bounds_adaptive_count() {
    let spec = load_real_spec(42, "boston_five_out", "mile_high_hub");
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    assert_eq!(engine.intent.observed_coverage, [u8::MAX, u8::MAX]);

    let mut ever_observed = [false; 2];
    let mut request_id = 1u64;
    for _ in 0..2400 {
        match engine.step(&mut sink) {
            StepStatus::AwaitingPostWhistle { ruling_id, .. } => {
                let epoch = engine
                    .state
                    .active_pending_ruling
                    .as_ref()
                    .map_or(0, |ruling| ruling.window_epoch);
                let _ = engine.accept_slice_command(
                    IngressCommand {
                        side: CommandSide::System,
                        phase: CommandPhase::PostWhistle,
                        client_request_id: request_id,
                        apply_at_tick: None,
                        payload: CommandPayload::System(SystemCommand::CloseChallengeWindow {
                            ruling_id,
                            window_epoch: epoch,
                        }),
                    },
                    &mut sink,
                );
                request_id += 1;
            }
            StepStatus::Finished { .. } | StepStatus::Aborted { .. } => break,
            _ => {}
        }
        for (t, obs) in ever_observed.iter_mut().enumerate() {
            if engine.intent.observed_coverage[t] != u8::MAX {
                *obs = true;
            }
        }
    }
    assert!(
        ever_observed[0] || ever_observed[1],
        "real 2400-tick match must write back observed_coverage from WorldBelief without manual injection"
    );
    // 幂等门验证：任一队自适应已记录回合数绝不会超过总回合编号 possession_id
    let total_poss = engine.state.possession_id.max(1);
    for t in 0..2 {
        assert!(
            engine.action_ledgers[t].last_adaptation_possession_id == u32::MAX
                || engine.action_ledgers[t].last_adaptation_possession_id <= total_poss,
            "adaptation possession id must stay bounded by live possession_id"
        );
    }
}
