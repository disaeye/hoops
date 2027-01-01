use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::{
    step_with_batch_ai, BallState, GameEndReason, GamePhase, MatchInitSpecV2, NullSimSink,
    PublicFrameV1, SimulationEngine, StateHashMode, StepStatus,
};

fn spec(rule: &str, seed: u64) -> MatchInitSpecV2 {
    ConfigBundle::load_from_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs"))
        .unwrap()
        .build_match_init_spec(
            rule,
            "boston_five_out",
            "mile_high_hub",
            seed,
            StateHashMode::Disabled,
        )
        .unwrap()
}

fn is_live(frame: &PublicFrameV1) -> bool {
    matches!(
        GamePhase::from_u8(frame.game_phase),
        Some(GamePhase::LiveBall | GamePhase::ReboundScramble | GamePhase::ShotInFlight)
    )
}

#[derive(Debug, Default)]
struct NavigationStats {
    end_reason: Option<GameEndReason>,
    live_ticks: usize,
    active_out_samples: usize,
    hands_free_grounded_exits: usize,
    clean_live_exits: usize,
    first_clean_exit: Option<(u32, usize, (i16, i16))>,
    clean_live_offense_exits: usize,
    clean_live_defense_exits: usize,
    longest_live_stint: u32,
    worst_overrun_mm: u32,
    legal_inbounder_frames: usize,
}

fn measure(rule: &str, seed: u64, limit: u32) -> NavigationStats {
    let spec = spec(rule, seed);
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands = Vec::new();
    let mut stats = NavigationStats::default();
    let half_length_mm = spec.ruleset.court.length_m * 500.0;
    let half_width_mm = spec.ruleset.court.width_m * 500.0;
    // Discard centimetre-scale quantization noise; distinguish meaningful excursions.
    let excess = |x: i16, y: i16| {
        (f64::from(x).abs() - half_length_mm).max(f64::from(y).abs() - half_width_mm)
    };
    let mut stints = [0u32; 10];
    let mut inbounder_reentry = [false; 10];
    for _ in 0..limit {
        let pre = engine.last_public_frame;
        commands.clear();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let post = engine.last_public_frame;
        let live = is_live(&post);
        stats.live_ticks += usize::from(live);
        for (slot, cur) in post.players.iter().enumerate() {
            let before = &pre.players[slot];
            if cur.roster_idx == u8::MAX {
                stints[slot] = 0;
                inbounder_reentry[slot] = false;
                continue;
            }
            let overrun = excess(cur.x_mm, cur.y_mm);
            if post.game_phase == GamePhase::InboundSetup as u8
                && post.ball_owner_slot == slot as i8
                && overrun >= 0.0
            {
                stats.legal_inbounder_frames += 1;
            }
            if !live || overrun < 25.0 {
                stints[slot] = 0;
                inbounder_reentry[slot] = false;
                continue;
            }
            if before.roster_idx != cur.roster_idx {
                stints[slot] = 0;
                inbounder_reentry[slot] = false;
            }
            // A player who was legally out of bounds during InboundSetup (the inbounder)
            // re-enters smoothly on foot once LiveBall starts; still bounded by longest_live_stint,
            // but not misclassified as an unforced live-ball excursion.
            if pre.game_phase == GamePhase::InboundSetup as u8
                && post.game_phase == GamePhase::LiveBall as u8
                && before.roster_idx == cur.roster_idx
                && excess(before.x_mm, before.y_mm) >= 25.0
            {
                inbounder_reentry[slot] = true;
            }
            if !inbounder_reentry[slot] {
                stats.active_out_samples += 1;
            }
            stints[slot] += 1;
            stats.longest_live_stint = stats.longest_live_stint.max(stints[slot]);
            stats.worst_overrun_mm = stats.worst_overrun_mm.max(overrun.round() as u32);
            if !is_live(&pre)
                || before.roster_idx != cur.roster_idx
                || excess(before.x_mm, before.y_mm) >= 25.0
                || (before.public_flags | cur.public_flags) & (0x01 | 0x04 | 0x40) != 0
            {
                continue;
            }
            stats.hands_free_grounded_exits += 1;
            if pre.game_phase == GamePhase::LiveBall as u8
                && post.game_phase == GamePhase::LiveBall as u8
                && matches!(
                    BallState::from_u8(pre.ball_state),
                    Some(BallState::Held | BallState::Dribble)
                )
                && matches!(
                    BallState::from_u8(post.ball_state),
                    Some(BallState::Held | BallState::Dribble)
                )
            {
                stats.clean_live_exits += 1;
                if slot / 5 == usize::from(post.possession_side) {
                    stats.clean_live_offense_exits += 1;
                } else {
                    stats.clean_live_defense_exits += 1;
                }
                let target = engine.last_debug_frame.player_debug[slot];
                stats.first_clean_exit.get_or_insert((
                    post.tick,
                    slot,
                    (target.target_x_cm, target.target_y_cm),
                ));
            }
        }
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            stats.end_reason = engine.state.end_reason;
            break;
        }
    }
    stats
}

#[test]
fn fixed_seed_games_limit_unforced_excursions_without_blocking_inbounders() {
    for (rule, seed) in [("nba", 42), ("fiba", 7), ("nba", 33), ("nba", 77)] {
        let report = measure(rule, seed, hoops_core::MAX_SIM_TICKS);
        println!("{rule}/{seed}: {report:?}");
        assert_eq!(report.end_reason, Some(GameEndReason::Normal));
        assert!(report.legal_inbounder_frames > 0);
        // One new grounded non-handler exit per 300 live ticks at most. This is
        // an empirical regression budget, not a rule banning legitimate runoff.
        assert!(
            report.clean_live_exits * 300 <= report.live_ticks,
            "{rule}/{seed}: {report:?}"
        );
        // Ten player slots per tick: at most 0.25% of live slot samples (excluding legal inbounder re-entry).
        assert!(
            report.active_out_samples * 40 <= report.live_ticks,
            "{rule}/{seed}: {report:?}"
        );
        // Catch the separate failure where spacing cancels re-entry for several seconds.
        assert!(report.longest_live_stint <= 20, "{rule}/{seed}: {report:?}");
    }
}
