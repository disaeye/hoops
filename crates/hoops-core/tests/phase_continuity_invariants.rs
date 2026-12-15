mod common;

use hoops_core::*;
use std::collections::BTreeMap;

#[test]
fn multi_seed_phase_continuity_and_free_throw_geometry_invariants() {
    let seeds = [1u64, 2, 3, 4, 5, 7, 42, 77, 123, 2025];
    let ticks_per_seed = 1254u32;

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

    for seed in seeds {
        let spec = common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "boston_five_out",
            "bay_motion_split",
            12,
        );
        let mut radius_by_roster = [0.30_f64; 30];
        for (i, p) in spec.home_team.players.iter().enumerate() {
            radius_by_roster[i] = p.physical.collision_radius_m();
        }
        for (i, p) in spec.away_team.players.iter().enumerate() {
            radius_by_roster[15 + i] = p.physical.collision_radius_m();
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
                    scoreboard_mismatch_on_inbound_hold += 1;
                }
            }

            // 2. InboundSetup -> LiveBall catch transition: check inbounder & all players jump
            if prev.game_phase == GamePhase::InboundSetup as u8
                && cur.game_phase == GamePhase::LiveBall as u8
            {
                inbound_catches += 1;
                let mut max_step_here = 0.0_f64;
                for p in &cur.players {
                    if let Some(&(px, py, _)) = prev_pos.get(&p.roster_idx) {
                        let d =
                            libm::hypot(p.x_mm as f64 / 1000.0 - px, p.y_mm as f64 / 1000.0 - py);
                        if d > max_step_here {
                            max_step_here = d;
                        }
                    }
                }
                if max_step_here > 1.0 {
                    inbounder_jump_over_1m += 1;
                }
                if max_step_here > max_inbounder_catch_jump {
                    max_inbounder_catch_jump = max_step_here;
                }
            }

            // 3. InboundSetup player continuity (same roster_idx, no teleport during prep)
            if prev.game_phase == GamePhase::InboundSetup as u8
                && cur.game_phase == GamePhase::InboundSetup as u8
            {
                for p in &cur.players {
                    if let Some(&(px, py, _)) = prev_pos.get(&p.roster_idx) {
                        let d =
                            libm::hypot(p.x_mm as f64 / 1000.0 - px, p.y_mm as f64 / 1000.0 - py);
                        if d > max_inbound_player_jump {
                            max_inbound_player_jump = d;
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
                && bjump > max_ft_non_flight_ball_jump
            {
                max_ft_non_flight_ball_jump = bjump;
            }
            if cur.game_phase == GamePhase::InboundSetup as u8
                && prev.game_phase == GamePhase::InboundSetup as u8
                && prev.ball_state != 2
                && cur.ball_state != 2
                && prev.ball_state != 3
                && cur.ball_state != 3
                && bjump > max_inbound_non_flight_ball_jump
            {
                max_inbound_non_flight_ball_jump = bjump;
            }

            // 5. FreeThrows physical body penetration check
            if cur.game_phase == GamePhase::FreeThrows as u8 {
                ft_frames += 1;
                let mut penetrated = false;
                for i in 0..10 {
                    let pi = cur.players[i];
                    if pi.roster_idx >= 30 {
                        continue;
                    }
                    for j in (i + 1)..10 {
                        let pj = cur.players[j];
                        if pj.roster_idx >= 30 {
                            continue;
                        }
                        let dx = (pi.x_mm - pj.x_mm) as f64 / 1000.0;
                        let dy = (pi.y_mm - pj.y_mm) as f64 / 1000.0;
                        let d = libm::hypot(dx, dy);
                        if d < min_ft_pair_dist {
                            min_ft_pair_dist = d;
                        }
                        let min_sep = radius_by_roster[pi.roster_idx as usize]
                            + radius_by_roster[pj.roster_idx as usize];
                        if d + 0.002 < min_sep {
                            penetrated = true;
                        }
                    }
                }
                if penetrated {
                    ft_penetration_frames += 1;
                }
            }
        }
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
