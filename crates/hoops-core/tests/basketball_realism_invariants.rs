mod common;

use hoops_core::*;

#[derive(Default)]
struct SeedRealismStats {
    max_offball_stationary_streak: u32,
    offball_frontcourt_ticks: u64,
    offball_frontcourt_stationary_ticks: u64,
    total_3pa: u32,
    deep_3pa_gt_8589: u32,
    non_urgent_deep_3pa: u32,
    transition_frames: u64,
    transition_spread_sum: f64,
    transition_wide_frames: u64,
    paint_threat_frames: u64,
    paint_help_within_35m_frames: u64,
    paint_lowman_active_frames: u64,
    paint_2nd_def_dist_sum: f64,
    total_passes: u32,
    perim_chain_passes: u32,
}

fn run_seed(seed: u64, ticks_per_seed: u32, geom: &physics::CourtGeometry) -> SeedRealismStats {
    let mut s = SeedRealismStats::default();
    let spec = common::make_init_spec_with_ruleset(
        seed,
        RuleSet::nba_default(),
        "boston_five_out",
        "bay_motion_split",
        12,
    );
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut req_id = 1u64;

    let mut prev_pos: [[f64; 2]; 30] = [[0.0; 2]; 30];
    let mut has_prev = [false; 30];
    let mut stationary_streak = [0u32; 30];

    while sink.public_frames.len() < ticks_per_seed as usize {
        match engine.step(&mut sink) {
            StepStatus::TickCompleted { .. } => {
                let Some(frame) = sink.public_frames.last() else {
                    continue;
                };
                if frame.game_phase == GamePhase::LiveBall as u8 {
                    if frame.possession_side > 1 {
                        stationary_streak = [0; 30];
                        continue;
                    }
                    let off_side = frame.possession_side as usize;
                    let def_side = 1 - off_side;
                    let attack_dir = rules::attack_direction(frame.quarter, off_side);
                    let rim_xy = geom.rim_xy(attack_dir);

                    // I-04: Off-ball frontcourt stationary streak on offense
                    let off_range = if off_side == 0 { 0..5 } else { 5..10 };
                    for slot in off_range.clone() {
                        let p = &frame.players[slot];
                        let r = usize::from(p.roster_idx);
                        if r >= 30 {
                            continue;
                        }
                        let x = p.x_mm as f64 / 1000.0;
                        let y = p.y_mm as f64 / 1000.0;
                        let is_offball = frame.ball_owner_slot != slot as i8;
                        let in_frontcourt = x * attack_dir > 0.5;
                        if is_offball && in_frontcourt {
                            s.offball_frontcourt_ticks += 1;
                            if has_prev[r]
                                && libm::hypot(x - prev_pos[r][0], y - prev_pos[r][1]) < 0.01
                            {
                                stationary_streak[r] += 1;
                                s.offball_frontcourt_stationary_ticks += 1;
                                if stationary_streak[r] > s.max_offball_stationary_streak {
                                    s.max_offball_stationary_streak = stationary_streak[r];
                                }
                            } else {
                                stationary_streak[r] = 0;
                            }
                        } else {
                            stationary_streak[r] = 0;
                        }
                    }

                    // I-06: Transition lateral spread
                    if engine.state.transition_window_ds[off_side] > 0 {
                        s.transition_frames += 1;
                        let mut min_y = f64::INFINITY;
                        let mut max_y = f64::NEG_INFINITY;
                        for slot in off_range.clone() {
                            let y = frame.players[slot].y_mm as f64 / 1000.0;
                            if y < min_y {
                                min_y = y;
                            }
                            if y > max_y {
                                max_y = y;
                            }
                        }
                        let spread = (max_y - min_y).max(0.0);
                        s.transition_spread_sum += spread;
                        if spread >= 8.0 {
                            s.transition_wide_frames += 1;
                        }
                    }

                    // I-07: Paint/rim threat help coverage
                    let bx = frame.ball_x_mm as f64 / 1000.0;
                    let by = frame.ball_y_mm as f64 / 1000.0;
                    let ball_dist_rim = libm::hypot(bx - rim_xy.0, by - rim_xy.1);
                    if ball_dist_rim <= 4.5 && frame.ball_state == 0 {
                        s.paint_threat_frames += 1;
                        let def_range = if def_side == 0 { 0..5 } else { 5..10 };
                        let mut close_defs = 0u32;
                        let mut def_rim_dists = [99.0_f64; 5];
                        for (i, slot) in def_range.clone().enumerate() {
                            let dx = frame.players[slot].x_mm as f64 / 1000.0;
                            let dy = frame.players[slot].y_mm as f64 / 1000.0;
                            let dr = libm::hypot(dx - rim_xy.0, dy - rim_xy.1);
                            def_rim_dists[i] = dr;
                            if dr <= 3.5 {
                                close_defs += 1;
                            }
                        }
                        def_rim_dists.sort_by(|a, b| a.total_cmp(b));
                        s.paint_2nd_def_dist_sum += def_rim_dists[1];
                        if close_defs >= 2 {
                            s.paint_help_within_35m_frames += 1;
                        }
                        if let Some(dbg) = sink.debug_frames.last() {
                            if def_range
                                .clone()
                                .any(|slot| (dbg.player_debug[slot].debug_flags & (1 << 3)) != 0)
                            {
                                s.paint_lowman_active_frames += 1;
                            }
                        }
                    }
                } else {
                    stationary_streak = [0; 30];
                }

                for p in &frame.players {
                    let r = usize::from(p.roster_idx);
                    if r < 30 {
                        prev_pos[r] = [p.x_mm as f64 / 1000.0, p.y_mm as f64 / 1000.0];
                        has_prev[r] = true;
                    }
                }
            }
            StepStatus::AwaitingPostWhistle { ruling_id, .. } => {
                let epoch = engine
                    .state
                    .active_pending_ruling
                    .as_ref()
                    .map_or(0, |r| r.window_epoch);
                let _ = engine.accept_slice_command(
                    IngressCommand {
                        side: CommandSide::System,
                        phase: CommandPhase::PostWhistle,
                        client_request_id: req_id,
                        apply_at_tick: None,
                        payload: CommandPayload::System(SystemCommand::CloseChallengeWindow {
                            ruling_id,
                            window_epoch: epoch,
                        }),
                    },
                    &mut sink,
                );
                req_id += 1;
            }
            StepStatus::Aborted { reason, tick } => {
                panic!("G0/G1 violation: simulation aborted at tick {tick} for seed {seed}: {reason:?}");
            }
            StepStatus::Finished { .. } => break,
        }
        // G0/G1 hard physics sanity: no NaN/Inf in ball or active player coordinates.
        assert!(
            engine.state.ball.position_m.iter().all(|v| v.is_finite())
                && engine.state.ball.velocity_m_s.iter().all(|v| v.is_finite()),
            "G0/G1 violation: non-finite ball position at tick {} (seed={seed})",
            engine.state.sim_tick
        );
        for side in 0..2 {
            for &r in &engine.state.team_states[side].active_lineup_slots {
                if r != ROSTER_IDX_NONE {
                    let p = &engine.state.players[usize::from(r)];
                    assert!(
                        p.x_m.is_finite()
                            && p.y_m.is_finite()
                            && p.z_m.is_finite()
                            && p.vx_m_s.is_finite()
                            && p.vy_m_s.is_finite(),
                        "G0/G1 violation: non-finite player {r} kinematics at tick {} (seed={seed})",
                        engine.state.sim_tick
                    );
                }
            }
        }
    }
    assert!(
        !sink.public_frames.is_empty(),
        "G0/G1 violation: no public frames emitted for seed {seed}"
    );
    assert!(
        !matches!(
            engine.state.end_reason,
            Some(
                GameEndReason::DeterminismInvariantViolation
                    | GameEndReason::MaxSimTicksExceeded
            )
        ),
        "G0/G1 violation: abnormal end_reason {:?} for seed {seed}",
        engine.state.end_reason
    );

    // Count perimeter pass chains (consecutive passes within 30 ticks both > 5.8m from rim)
    let mut prev_pass: Option<(u8, u32, bool)> = None;
    for ev in &sink.events {
        match ev.payload {
            GameRecordEventPayload::PassCompleted {
                passer_roster_idx,
                catcher_roster_idx,
                ..
            } => {
                s.total_passes += 1;
                let team_side = if passer_roster_idx < 15 {
                    0usize
                } else {
                    1usize
                };
                let attack_dir = rules::attack_direction(ev.quarter, team_side);
                let rim_xy = geom.rim_xy(attack_dir);
                let is_perim = sink
                    .public_frames
                    .iter()
                    .find(|f| f.tick == ev.tick)
                    .is_some_and(|f| {
                        let find_xy = |r: u8| {
                            f.players.iter().find(|p| p.roster_idx == r).map(|p| {
                                libm::hypot(
                                    p.x_mm as f64 / 1000.0 - rim_xy.0,
                                    p.y_mm as f64 / 1000.0 - rim_xy.1,
                                )
                            })
                        };
                        find_xy(passer_roster_idx).is_some_and(|d| d > 5.8)
                            && find_xy(catcher_roster_idx).is_some_and(|d| d > 5.8)
                    });
                if let Some((pside, ptick, p_perim)) = prev_pass {
                    if pside == team_side as u8
                        && ev.tick.saturating_sub(ptick) <= 30
                        && p_perim
                        && is_perim
                    {
                        s.perim_chain_passes += 1;
                    }
                }
                prev_pass = Some((team_side as u8, ev.tick, is_perim));
            }
            GameRecordEventPayload::ShotReleased { .. }
            | GameRecordEventPayload::PossessionEstablished { .. } => {
                prev_pass = None;
            }
            _ => {}
        }
    }

    // I-05: 3PA and deep 3PA (> 8.589m) from ShotAttempt events
    for ev in &sink.events {
        if let GameRecordEventPayload::ShotReleased {
            shooter_roster_idx,
            shot_value,
            release_x_mm,
            release_y_mm,
            ..
        } = ev.payload
        {
            if shot_value == 3 {
                s.total_3pa += 1;
                let team_side = if shooter_roster_idx < 15 {
                    0usize
                } else {
                    1usize
                };
                let attack_dir = rules::attack_direction(ev.quarter, team_side);
                let rim_xy = geom.rim_xy(attack_dir);
                let d = libm::hypot(
                    f64::from(release_x_mm) / 1000.0 - rim_xy.0,
                    f64::from(release_y_mm) / 1000.0 - rim_xy.1,
                );
                if d > 8.589 {
                    s.deep_3pa_gt_8589 += 1;
                    if ev.shot_clock_ds > 40 && ev.game_clock_ds > 40 {
                        s.non_urgent_deep_3pa += 1;
                    }
                }
            }
        }
    }

    s
}

#[test]
fn multi_seed_basketball_realism_metrics() {
    let seeds = [1u64, 2, 3, 4, 5, 7, 42, 77, 123, 2025];
    let ticks_per_seed = 1254u32;
    let geom = physics::CourtGeometry::from_rules(&RuleSet::nba_default().court);

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(seeds.len());

    let per_seed: Vec<SeedRealismStats> = if workers <= 1 {
        seeds
            .iter()
            .map(|&seed| run_seed(seed, ticks_per_seed, &geom))
            .collect()
    } else {
        let mut results: Vec<Option<SeedRealismStats>> = (0..seeds.len()).map(|_| None).collect();
        let geom_ref = &geom;
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|w| {
                    scope.spawn(move || {
                        let mut local = Vec::new();
                        for idx in (w..seeds.len()).step_by(workers) {
                            local.push((idx, run_seed(seeds[idx], ticks_per_seed, geom_ref)));
                        }
                        local
                    })
                })
                .collect();
            for h in handles {
                for (idx, stat) in h.join().expect("worker panicked") {
                    results[idx] = Some(stat);
                }
            }
        });
        results.into_iter().map(|r| r.unwrap()).collect()
    };

    let mut max_offball_stationary_streak = 0u32;
    let mut offball_frontcourt_ticks = 0u64;
    let mut offball_frontcourt_stationary_ticks = 0u64;
    let mut total_3pa = 0u32;
    let mut deep_3pa_gt_8589 = 0u32;
    let mut non_urgent_deep_3pa = 0u32;
    let mut transition_frames = 0u64;
    let mut transition_spread_sum = 0.0_f64;
    let mut transition_wide_frames = 0u64;
    let mut paint_threat_frames = 0u64;
    let mut paint_help_within_35m_frames = 0u64;
    let mut paint_lowman_active_frames = 0u64;
    let mut paint_2nd_def_dist_sum = 0.0_f64;
    let mut total_passes = 0u32;
    let mut perim_chain_passes = 0u32;

    for st in per_seed {
        max_offball_stationary_streak =
            max_offball_stationary_streak.max(st.max_offball_stationary_streak);
        offball_frontcourt_ticks += st.offball_frontcourt_ticks;
        offball_frontcourt_stationary_ticks += st.offball_frontcourt_stationary_ticks;
        total_3pa += st.total_3pa;
        deep_3pa_gt_8589 += st.deep_3pa_gt_8589;
        non_urgent_deep_3pa += st.non_urgent_deep_3pa;
        transition_frames += st.transition_frames;
        transition_spread_sum += st.transition_spread_sum;
        transition_wide_frames += st.transition_wide_frames;
        paint_threat_frames += st.paint_threat_frames;
        paint_help_within_35m_frames += st.paint_help_within_35m_frames;
        paint_lowman_active_frames += st.paint_lowman_active_frames;
        paint_2nd_def_dist_sum += st.paint_2nd_def_dist_sum;
        total_passes += st.total_passes;
        perim_chain_passes += st.perim_chain_passes;
    }

    let offball_stat_pct = if offball_frontcourt_ticks > 0 {
        100.0 * (offball_frontcourt_stationary_ticks as f64) / (offball_frontcourt_ticks as f64)
    } else {
        0.0
    };
    let deep_3pa_pct = if total_3pa > 0 {
        100.0 * (deep_3pa_gt_8589 as f64) / (total_3pa as f64)
    } else {
        0.0
    };
    let mean_trans_spread = if transition_frames > 0 {
        transition_spread_sum / (transition_frames as f64)
    } else {
        0.0
    };
    let trans_wide_pct = if transition_frames > 0 {
        100.0 * (transition_wide_frames as f64) / (transition_frames as f64)
    } else {
        0.0
    };
    let paint_help_pct = if paint_threat_frames > 0 {
        100.0 * (paint_help_within_35m_frames as f64) / (paint_threat_frames as f64)
    } else {
        0.0
    };
    let paint_lowman_pct = if paint_threat_frames > 0 {
        100.0 * (paint_lowman_active_frames as f64) / (paint_threat_frames as f64)
    } else {
        0.0
    };

    eprintln!(
        "=== 10-seed Basketball Realism Metrics ===\n\
         I-04 max_offball_stationary_streak={max_offball_stationary_streak} ticks, \
         offball_stationary_pct={offball_stat_pct:.2}% ({offball_frontcourt_stationary_ticks}/{offball_frontcourt_ticks})\n\
         I-05 total_3pa={total_3pa}, deep_3pa_gt_8589={deep_3pa_gt_8589} ({deep_3pa_pct:.1}%), \
         non_urgent_deep_3pa={non_urgent_deep_3pa}\n\
         I-06 transition_frames={transition_frames}, mean_spread={mean_trans_spread:.2}m, \
         wide_ge_8m={trans_wide_pct:.1}%\n\
         I-05b total_passes={total_passes}, perim_chain_passes={perim_chain_passes}\n\
         I-07 paint_threat_frames={paint_threat_frames}, help_within_35m={paint_help_pct:.1}%, \
         lowman_active={paint_lowman_pct:.1}%, mean_2nd_def_rim_dist={:.2}m",
        if paint_threat_frames > 0 {
            paint_2nd_def_dist_sum / paint_threat_frames as f64
        } else {
            0.0
        }
    );

    let strict_g3 = std::env::var("HOOPS_STRICT_G3").ok().as_deref() == Some("1");
    let g3_checks = [
        (
            "I-04 offball_stat_pct <= 9.5%",
            offball_stat_pct <= 9.5,
            format!("{offball_stat_pct:.2}%"),
        ),
        (
            "I-05 non_urgent_deep_3pa <= 3",
            non_urgent_deep_3pa <= 3,
            format!("{non_urgent_deep_3pa}"),
        ),
        (
            "I-07 paint_lowman_pct >= 75.0%",
            paint_lowman_pct >= 75.0,
            format!("{paint_lowman_pct:.1}%"),
        ),
        (
            "I-07 paint_help_pct >= 50.0%",
            paint_help_pct >= 50.0,
            format!("{paint_help_pct:.1}%"),
        ),
    ];

    eprintln!(
        "[G3 Diagnostic Report] mode={}",
        if strict_g3 {
            "STRICT (HOOPS_STRICT_G3=1)"
        } else {
            "REPORT-ONLY"
        }
    );
    for (label, passed, actual) in &g3_checks {
        let status = if *passed { "PASS" } else { "WARN" };
        eprintln!("  [{status}] {label} (actual={actual})");
    }

    if strict_g3 {
        assert!(
            offball_stat_pct <= 9.5,
            "I-04 regression: off-ball frontcourt stationary share too high: {offball_stat_pct:.2}%"
        );
        assert!(
            non_urgent_deep_3pa <= 3,
            "I-05 regression: too many non-urgent >8.589m 3PA: {non_urgent_deep_3pa}"
        );
        assert!(
            paint_lowman_pct >= 75.0,
            "I-07 regression: LowMan rim-threat activation too low: {paint_lowman_pct:.1}%"
        );
        assert!(
            paint_help_pct >= 50.0,
            "I-07 regression: paint help within 3.5m too low: {paint_help_pct:.1}%"
        );
    }
}
