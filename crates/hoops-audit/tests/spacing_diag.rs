// 完整 NBA 比赛的进攻站位验收：检查最近队友距离的中位数与严重拥堵帧比例。
use std::path::PathBuf;

use hoops_config::ConfigBundle;
use hoops_core::*;

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

#[ignore = "tier3-telemetry"]
#[test]
fn spacing_diagnostic_offensive_closest_pairs() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    loop {
        match step_with_batch_ai(&mut eng, &mut sink, &mut cmds) {
            StepStatus::Finished { .. } => break,
            st @ StepStatus::Aborted { .. } => panic!("spacing simulation aborted: {st:?}"),
            _ => {}
        }
    }

    let live = GamePhase::LiveBall as u8;
    let mut min_ds = Vec::new();
    let mut pair_counts = [[0u32; 5]; 5];
    let mut pair_dist_sum = [[0.0_f64; 5]; 5];
    let mut handler_involved = 0u32;
    let mut backcourt_frames = 0u32;
    let mut backcourt_crowded = 0u32;
    let mut frontcourt_crowded = 0u32;
    type SpacingSample = (u32, usize, Option<usize>, [(f64, f64); 5], (f64, f64));
    let mut samples: Vec<SpacingSample> = Vec::new();
    let mut action_counts: [u32; 20] = [0; 20];
    let mut crowded_action_counts: [u32; 20] = [0; 20];
    let mut pair_action_hist: Vec<(u8, u8, u32)> = Vec::new();
    let mut since_live_hist = [0u32; 4];
    let mut since_live = 0u32;
    let mut was_live = false;
    let mut episode_len_hist = [0u32; 5];
    let mut episode_len = 0u32;
    let mut crowd_with_handler_set_screen = 0u32;
    let mut early_samples: Vec<String> = Vec::new();

    for f in &sink.public_frames {
        let is_live = f.game_phase == live && f.possession_side < 2;
        if is_live && !was_live {
            since_live = 0;
        } else {
            since_live = since_live.saturating_add(1);
        }
        was_live = is_live;
        if !is_live {
            if episode_len > 0 {
                episode_len_hist[(episode_len.min(400) / 100) as usize] += 1;
            }
            episode_len = 0;
            continue;
        }
        let side = f.possession_side as usize;
        let base = side * 5;
        let mut pts = [(0.0_f64, 0.0_f64); 5];
        let mut present = [false; 5];
        for i in 0..5 {
            let s = &f.players[base + i];
            if s.roster_idx != ROSTER_IDX_NONE {
                pts[i] = (s.x_mm as f64 / 1000.0, s.y_mm as f64 / 1000.0);
                present[i] = true;
            }
        }
        let attack_dir = if side == 0 { 1.0 } else { -1.0 };
        let ball = (f.ball_x_mm as f64 / 1000.0, f.ball_y_mm as f64 / 1000.0);
        let in_frontcourt = ball.0 * attack_dir > 0.0;
        let mut best = (f64::INFINITY, 0usize, 0usize);
        for i in 0..5 {
            for j in (i + 1)..5 {
                if present[i] && present[j] {
                    let d = libm::hypot(pts[i].0 - pts[j].0, pts[i].1 - pts[j].1);
                    if d < best.0 {
                        best = (d, i, j);
                    }
                }
            }
        }
        if !best.0.is_finite() {
            continue;
        }
        min_ds.push(best.0);
        pair_counts[best.1][best.2] += 1;
        pair_dist_sum[best.1][best.2] += best.0;
        let owner_pos = if f.ball_owner_slot >= 0 {
            Some((f.ball_owner_slot as usize) % 5)
        } else {
            None
        };
        if owner_pos == Some(best.1) || owner_pos == Some(best.2) {
            handler_involved += 1;
        }
        let crowded = best.0 < 1.8;
        if in_frontcourt {
            if crowded {
                frontcourt_crowded += 1;
            }
        } else {
            backcourt_frames += 1;
            if crowded {
                backcourt_crowded += 1;
            }
        }
        for i in 0..5 {
            let act = (f.players[base + i].visible_action as usize).min(19);
            action_counts[act] += 1;
            if crowded {
                crowded_action_counts[act] += 1;
            }
        }
        if crowded {
            let (mut a_a, mut a_b) = (
                f.players[base + best.1].visible_action,
                f.players[base + best.2].visible_action,
            );
            if a_a > a_b {
                core::mem::swap(&mut a_a, &mut a_b);
            }
            if let Some(entry) = pair_action_hist
                .iter_mut()
                .find(|e| e.0 == a_a && e.1 == a_b)
            {
                entry.2 += 1;
            } else {
                pair_action_hist.push((a_a, a_b, 1));
            }
            let bucket = match since_live {
                0..=5 => 0,
                6..=15 => 1,
                16..=40 => 2,
                _ => 3,
            };
            since_live_hist[bucket] += 1;
            episode_len += 1;
            if since_live <= 5 && early_samples.len() < 14 {
                let rel: Vec<String> = pts
                    .iter()
                    .enumerate()
                    .map(|(i, (x, y))| {
                        format!(
                            "{}{:?}@({:.1},{:.1})",
                            i,
                            f.players[base + i].visible_action,
                            x,
                            y
                        )
                    })
                    .collect();
                early_samples.push(format!(
                    "tick={} since_live={} side={} owner={:?} ball=({:.1},{:.1}) phase_gc_ds={} shot_clock_ds={} closest={:.2} pts={rel:?}",
                    f.tick, since_live, side, owner_pos, ball.0, ball.1, f.game_clock_ds, f.shot_clock_ds, best.0
                ));
            }
            if owner_pos == Some(best.1) || owner_pos == Some(best.2) {
                let other = if owner_pos == Some(best.1) {
                    best.2
                } else {
                    best.1
                };
                if f.players[base + other].visible_action == PlayerActionState::SetScreen as u8 {
                    crowd_with_handler_set_screen += 1;
                }
            }
        } else if episode_len > 0 {
            episode_len_hist[(episode_len.min(400) / 100) as usize] += 1;
            episode_len = 0;
        }
        if f.tick % 900 == 0 && samples.len() < 40 {
            samples.push((f.tick, side, owner_pos, pts, ball));
        }
    }
    let n = min_ds.len();
    assert!(
        n > 0,
        "spacing diagnostic must observe live offensive frames"
    );
    let crowded_total = min_ds.iter().filter(|&&d| d < 1.8).count();
    min_ds.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| min_ds[(((n - 1) as f64) * p).round() as usize];
    let median = q(0.50);
    let crowded_fraction = crowded_total as f64 / n as f64;
    assert!(
        median >= 2.15,
        "median closest offensive-player spacing must be >= 2.15 m, got {median:.3} m"
    );
    assert!(
        crowded_fraction < 0.03,
        "closest offensive-player spacing below 1.8 m must be < 3%, got {:.2}%",
        crowded_fraction * 100.0
    );
    println!(
        "live_frames={n} p10={:.2} p25={:.2} p50={:.2} p75={:.2} p90={:.2} frac<1.8={:.3} frac<2.15={:.3} handler_involved={:.3}",
        q(0.10), q(0.25), q(0.50), q(0.75), q(0.90),
        min_ds.iter().filter(|&&d| d < 1.8).count() as f64 / n as f64,
        min_ds.iter().filter(|&&d| d < 2.15).count() as f64 / n as f64,
        handler_involved as f64 / n as f64,
    );
    println!(
        "backcourt_frames={backcourt_frames} backcourt_crowded={backcourt_crowded} frontcourt_crowded={frontcourt_crowded}"
    );
    for i in 0..5 {
        for j in (i + 1)..5 {
            if pair_counts[i][j] > 0 {
                println!(
                    "closest pair pos{i}-pos{j}: frames={} share={:.3} mean_d={:.2}",
                    pair_counts[i][j],
                    pair_counts[i][j] as f64 / n as f64,
                    pair_dist_sum[i][j] / pair_counts[i][j] as f64
                );
            }
        }
    }
    for (act, count) in action_counts.iter().enumerate() {
        if *count > 0 {
            println!(
                "action {act}: players_frames={count} crowded_share={:.3}",
                crowded_action_counts[act] as f64 / *count as f64
            );
        }
    }
    pair_action_hist.sort_by_key(|e| core::cmp::Reverse(e.2));
    for (a_a, a_b, count) in pair_action_hist.iter().take(14) {
        println!(
            "crowded closest pair actions {a_a}-{a_b}: frames={count} share_of_crowded={:.3}",
            *count as f64 / crowded_total as f64
        );
    }
    println!(
        "crowded by ticks since live start: 0-5={} 6-15={} 16-40={} >40={}; handler-vs-SetScreen crowded={}",
        since_live_hist[0], since_live_hist[1], since_live_hist[2], since_live_hist[3], crowd_with_handler_set_screen
    );
    println!(
        "crowded episode length (frames): 1-9={} 10-99={} 100-199={} 200-299={} 300+={}",
        episode_len_hist[0],
        episode_len_hist[1],
        episode_len_hist[2],
        episode_len_hist[3],
        episode_len_hist[4]
    );
    for line in &early_samples {
        println!("{line}");
    }
    for (tick, side, owner, pts, ball) in samples {
        let rel: Vec<String> = pts
            .iter()
            .map(|(x, y)| format!("({:.1},{:.1})", x, y))
            .collect();
        println!(
            "tick={tick} side={side} owner={owner:?} ball=({:.1},{:.1}) pts={rel:?}",
            ball.0, ball.1
        );
    }
}
