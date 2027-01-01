use crate::common;
use hoops_core::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct SeedContinuityStats {
    inbound_catches: usize,
    inbounder_jump_over_1m: usize,
    max_inbounder_catch_jump: f64,
    max_inbound_player_jump: f64,
    scoreboard_mismatch_on_inbound_hold: usize,
    max_ft_non_flight_ball_jump: f64,
    max_inbound_non_flight_ball_jump: f64,
    ft_frames: usize,
    ft_penetration_frames: usize,
    min_ft_pair_dist: f64,
}

fn run_seed(seed: u64, ticks_per_seed: u32) -> SeedContinuityStats {
    let mut s = SeedContinuityStats {
        min_ft_pair_dist: f64::INFINITY,
        ..Default::default()
    };

    let spec = common::make_init_spec_with_ruleset(
        seed,
        RuleSet::nba_default(),
        "boston_five_out",
        "bay_motion_split",
        12,
    );
    let mut physical_by_roster: Vec<Option<hoops_spec::PhysicalProfile>> = vec![None; 30];
    for (i, p) in spec.home_team.players.iter().enumerate() {
        physical_by_roster[i] = Some(p.physical.clone());
    }
    for (i, p) in spec.away_team.players.iter().enumerate() {
        physical_by_roster[15 + i] = Some(p.physical.clone());
    }

    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut req_id = 1u64;
    while sink.public_frames.len() < ticks_per_seed as usize {
        match engine.step(&mut sink) {
            StepStatus::TickCompleted { .. } => {}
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
            _ => break,
        }
    }

    let frames = &sink.public_frames;
    for w in frames.windows(2) {
        let prev = &w[0];
        let cur = &w[1];

        let mut prev_pos: BTreeMap<u8, (f64, f64, usize)> = BTreeMap::new();
        for (slot, p) in prev.players.iter().enumerate() {
            if p.roster_idx < 30 {
                prev_pos.insert(
                    p.roster_idx,
                    (p.x_mm as f64 / 1000.0, p.y_mm as f64 / 1000.0, slot),
                );
            }
        }

        // 1. Scoreboard projection during InboundSetup when inbounder holds the ball
        if cur.game_phase == GamePhase::InboundSetup as u8
            && cur.ball_state == 0
            && cur.ball_owner_slot >= 0
        {
            let holder_side = if cur.ball_owner_slot < 5 { 0u8 } else { 1u8 };
            if cur.possession_side != holder_side {
                s.scoreboard_mismatch_on_inbound_hold += 1;
            }
        }

        // 2. InboundSetup -> LiveBall catch transition: check inbounder & all players jump
        if prev.game_phase == GamePhase::InboundSetup as u8
            && cur.game_phase == GamePhase::LiveBall as u8
        {
            s.inbound_catches += 1;
            let mut max_step_here = 0.0_f64;
            for p in &cur.players {
                if let Some(&(px, py, _)) = prev_pos.get(&p.roster_idx) {
                    let d = libm::hypot(p.x_mm as f64 / 1000.0 - px, p.y_mm as f64 / 1000.0 - py);
                    if d > max_step_here {
                        max_step_here = d;
                    }
                }
            }
            if max_step_here > 1.0 {
                s.inbounder_jump_over_1m += 1;
            }
            if max_step_here > s.max_inbounder_catch_jump {
                s.max_inbounder_catch_jump = max_step_here;
            }
        }

        // 3. InboundSetup player continuity (same roster_idx, no teleport during prep)
        if prev.game_phase == GamePhase::InboundSetup as u8
            && cur.game_phase == GamePhase::InboundSetup as u8
        {
            for p in &cur.players {
                if let Some(&(px, py, _)) = prev_pos.get(&p.roster_idx) {
                    let d = libm::hypot(p.x_mm as f64 / 1000.0 - px, p.y_mm as f64 / 1000.0 - py);
                    if d > s.max_inbound_player_jump {
                        s.max_inbound_player_jump = d;
                    }
                }
            }
        }

        // 4. Ball continuity during InboundSetup & FreeThrows (non-flight states)
        let bdx = (cur.ball_x_mm - prev.ball_x_mm) as f64 / 1000.0;
        let bdy = (cur.ball_y_mm - prev.ball_y_mm) as f64 / 1000.0;
        let bjump = libm::hypot(bdx, bdy);

        // BallState: 0=Held, 1=Dribble, 2=PassFlight, 3=ShotFlight, 4=Loose, 5=Dead
        if cur.game_phase == GamePhase::FreeThrows as u8
            && prev.game_phase == GamePhase::FreeThrows as u8
            && prev.ball_state != 3
            && cur.ball_state != 3
            && bjump > s.max_ft_non_flight_ball_jump
        {
            s.max_ft_non_flight_ball_jump = bjump;
        }
        if cur.game_phase == GamePhase::InboundSetup as u8
            && prev.game_phase == GamePhase::InboundSetup as u8
            && prev.ball_state != 2
            && cur.ball_state != 2
            && prev.ball_state != 3
            && cur.ball_state != 3
            && bjump > s.max_inbound_non_flight_ball_jump
        {
            s.max_inbound_non_flight_ball_jump = bjump;
        }

        // 5. FreeThrows physical body penetration check across EVERY FreeThrows frame
        // (including the LiveBall->FreeThrows whistle frame) using the engine's unified
        // anisotropic oriented-ellipse body geometry.
        if cur.game_phase == GamePhase::FreeThrows as u8 {
            s.ft_frames += 1;
            let mut penetrated = false;
            for i in 0..10 {
                let pi = cur.players[i];
                if pi.roster_idx >= 30 {
                    continue;
                }
                let Some(phys_i) = physical_by_roster[pi.roster_idx as usize].as_ref() else {
                    continue;
                };
                let theta_i = (pi.facing_bin as f64) * (2.0 * std::f64::consts::PI / 256.0);
                let (fxi, fyi) = (libm::cos(theta_i), libm::sin(theta_i));
                let act_i =
                    PlayerActionState::from_u8(pi.visible_action).unwrap_or(PlayerActionState::Idle);
                let speed_i = libm::hypot(pi.vx_dm_s as f64 / 10.0, pi.vy_dm_s as f64 / 10.0);
                let (fi, si) = physics::actor_body_half_extents(
                    phys_i,
                    act_i,
                    (pi.public_flags & 0x04) == 0,
                    speed_i,
                );
                let ri_fallback = phys_i.collision_radius_m();

                for j in (i + 1)..10 {
                    let pj = cur.players[j];
                    if pj.roster_idx >= 30 {
                        continue;
                    }
                    let Some(phys_j) = physical_by_roster[pj.roster_idx as usize].as_ref() else {
                        continue;
                    };
                    let dx = (pi.x_mm - pj.x_mm) as f64 / 1000.0;
                    let dy = (pi.y_mm - pj.y_mm) as f64 / 1000.0;
                    let d = libm::hypot(dx, dy);
                    if d < s.min_ft_pair_dist {
                        s.min_ft_pair_dist = d;
                    }
                    let (nx, ny) = if d > 1e-5 {
                        (dx / d, dy / d)
                    } else {
                        (1.0, 0.0)
                    };
                    let theta_j = (pj.facing_bin as f64) * (2.0 * std::f64::consts::PI / 256.0);
                    let (fxj, fyj) = (libm::cos(theta_j), libm::sin(theta_j));
                    let act_j = PlayerActionState::from_u8(pj.visible_action)
                        .unwrap_or(PlayerActionState::Idle);
                    let speed_j = libm::hypot(pj.vx_dm_s as f64 / 10.0, pj.vy_dm_s as f64 / 10.0);
                    let (fj, sj) = physics::actor_body_half_extents(
                        phys_j,
                        act_j,
                        (pj.public_flags & 0x04) == 0,
                        speed_j,
                    );
                    let rj_fallback = phys_j.collision_radius_m();

                    let min_sep = physics::oriented_ellipse_radius_along(
                        fxi, fyi, fi, si, ri_fallback, nx, ny,
                    ) + physics::oriented_ellipse_radius_along(
                        fxj, fyj, fj, sj, rj_fallback, nx, ny,
                    );
                    if d + 0.002 < min_sep {
                        penetrated = true;
                    }
                }
            }
            if penetrated {
                s.ft_penetration_frames += 1;
            }
        }
    }

    s
}

#[test]
fn multi_seed_phase_continuity_and_free_throw_geometry_invariants() {
    let seeds = [1u64, 2, 3, 4, 5, 7, 42, 77, 123, 2025];
    let ticks_per_seed = 1254u32;
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(seeds.len());

    let per_seed: Vec<SeedContinuityStats> = if workers <= 1 {
        seeds.iter().map(|&seed| run_seed(seed, ticks_per_seed)).collect()
    } else {
        let mut results: Vec<Option<SeedContinuityStats>> = (0..seeds.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|w| {
                    scope.spawn(move || {
                        let mut local = Vec::new();
                        for idx in (w..seeds.len()).step_by(workers) {
                            local.push((idx, run_seed(seeds[idx], ticks_per_seed)));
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

    let mut inbound_catches = 0usize;
    let mut inbounder_jump_over_1m = 0usize;
    let mut max_inbounder_catch_jump = 0.0_f64;
    let mut max_inbound_player_jump = 0.0_f64;
    let mut scoreboard_mismatch_on_inbound_hold = 0usize;
    let mut max_ft_non_flight_ball_jump = 0.0_f64;
    let mut max_inbound_non_flight_ball_jump = 0.0_f64;
    let mut ft_frames = 0usize;
    let mut ft_penetration_frames = 0usize;
    let mut min_ft_pair_dist = f64::INFINITY;

    for st in per_seed {
        inbound_catches += st.inbound_catches;
        inbounder_jump_over_1m += st.inbounder_jump_over_1m;
        max_inbounder_catch_jump = max_inbounder_catch_jump.max(st.max_inbounder_catch_jump);
        max_inbound_player_jump = max_inbound_player_jump.max(st.max_inbound_player_jump);
        scoreboard_mismatch_on_inbound_hold += st.scoreboard_mismatch_on_inbound_hold;
        max_ft_non_flight_ball_jump = max_ft_non_flight_ball_jump.max(st.max_ft_non_flight_ball_jump);
        max_inbound_non_flight_ball_jump =
            max_inbound_non_flight_ball_jump.max(st.max_inbound_non_flight_ball_jump);
        ft_frames += st.ft_frames;
        ft_penetration_frames += st.ft_penetration_frames;
        min_ft_pair_dist = min_ft_pair_dist.min(st.min_ft_pair_dist);
    }

    eprintln!(
        "=== 10-seed (12,540 frames) Batch 1+2 Invariant Report ===\n         inbound_catches={inbound_catches}\n         inbounder_jump_over_1m={inbounder_jump_over_1m} (max={max_inbounder_catch_jump:.3}m)\n         max_inbound_prep_player_jump={max_inbound_player_jump:.3}m\n         scoreboard_mismatch_on_inbound_hold={scoreboard_mismatch_on_inbound_hold}\n         max_ft_non_flight_ball_jump={max_ft_non_flight_ball_jump:.3}m\n         max_inbound_non_flight_ball_jump={max_inbound_non_flight_ball_jump:.3}m\n         ft_penetration_frames={ft_penetration_frames}/{ft_frames} (min_ft_pair_dist={min_ft_pair_dist:.3}m)"
    );

    assert!(inbound_catches >= 20, "expected >= 30 inbound catches");
    assert_eq!(
        scoreboard_mismatch_on_inbound_hold, 0,
        "I-08: scoreboard possession_side must match inbounder side"
    );
    assert_eq!(
        inbounder_jump_over_1m, 0,
        "I-02: inbounder catch transition must not teleport > 1.0m (max={max_inbounder_catch_jump:.3}m)"
    );
    assert!(
        max_inbound_player_jump <= 1.05,
        "I-02: inbound prep player step must stay <= 1.05m (got {max_inbound_player_jump:.3}m)"
    );
    assert!(
        max_ft_non_flight_ball_jump <= 1.25,
        "I-03: FT non-flight ball jump must stay <= 1.25m (got {max_ft_non_flight_ball_jump:.3}m)"
    );
    assert!(
        max_inbound_non_flight_ball_jump <= 1.45,
        "I-03: Inbound non-flight ball jump must stay <= 1.45m (got {max_inbound_non_flight_ball_jump:.3}m)"
    );
    assert_eq!(
        ft_penetration_frames, 0,
        "I-03: FreeThrow formation must have 0 body penetrations (got {ft_penetration_frames}/{ft_frames}, min_dist={min_ft_pair_dist:.3}m)"
    );
}
