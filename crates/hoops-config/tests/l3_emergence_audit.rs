use hoops_config::ConfigBundle;
use hoops_core::*;
use std::collections::BTreeMap;
use std::path::Path;

#[test]
#[ignore]
fn audit_l3_decision_emergence_with_tactical_catalog() {
    let cfg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&cfg_dir).expect("load config bundle");

    let matchups = [
        (42_u64, "bay_motion_split", "boston_five_out"),
        (77_u64, "boston_five_out", "mile_high_hub"),
        (101_u64, "mile_high_hub", "twin_towers_grit"),
    ];

    for (seed, home, away) in matchups {
        let spec = bundle
            .build_match_init_spec("nba", home, away, seed, StateHashMode::PerTickRolling)
            .expect("build match init spec");
        let mut sink = VecSimSink::default();
        let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        let run_ticks = 1800usize; // 3 minutes of game time
        eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 1,
            to_tick: run_ticks as u32,
            player_roster_idx: None,
            max_candidates: 6,
        });

        let mut cmds = Vec::new();
        let mut live_ticks = 0u32;
        let mut fc_live_ticks = 0u32;
        let mut call_screen_ticks = 0u32;
        let mut drive_intent_ticks = 0u32;
        let mut post_up_intent_ticks = 0u32;
        let mut set_screen_intent_ticks = 0u32;
        let mut set_screen_planted_ticks = 0u32;
        let mut set_screen_in_zone_ticks = 0u32;
        let mut set_screen_too_fast_ticks = 0u32;
        let mut set_screen_far_ticks = 0u32;
        let mut cut_intent_ticks = 0u32;
        let mut relocate_intent_ticks = 0u32;
        let mut hold_space_intent_ticks = 0u32;
        let mut paint_touch_possessions = 0u32;
        let mut poss_touched_paint = false;
        let mut prev_poss_id = eng.state.possession_id;
        let mut prev_owner_slot: Option<u8> = None;
        let mut pass_count_total = 0u32;
        let mut fc_pass_count = 0u32;
        let mut perimeter_to_perimeter_passes = 0u32;
        let mut ping_pong_passes = 0u32;
        let mut last_pass_pair: Option<(u8, u8, u32)> = None;
        let mut poss_passes_cur = 0u32;
        let mut poss_pass_hist: BTreeMap<u32, u32> = BTreeMap::new();
        let mut shots_total = 0u32;
        let mut poss_count = 0u32;
        let mut step_hist: BTreeMap<u8, u32> = BTreeMap::new();
        let mut prev_ball_in_flight = false;
        let mut pass_origin_dist_rim = 0.0_f64;
        let mut pass_origin_slot: Option<u8> = None;
        let mut pass_origin_fc = false;

        for _ in 0..run_ticks {
            let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
            if eng.state.game_phase != GamePhase::LiveBall {
                prev_owner_slot = None;
                prev_ball_in_flight = false;
                continue;
            }
            let Some(side) = eng.state.possession_side else {
                continue;
            };
            let Some(off_idx) = side.team_index() else {
                continue;
            };
            live_ticks += 1;
            if eng.state.possession_id != prev_poss_id {
                if poss_touched_paint {
                    paint_touch_possessions += 1;
                }
                if poss_count > 0 {
                    *poss_pass_hist.entry(poss_passes_cur.min(8)).or_insert(0) += 1;
                }
                poss_touched_paint = false;
                poss_passes_cur = 0;
                prev_poss_id = eng.state.possession_id;
                poss_count += 1;
                last_pass_pair = None;
            }
            let attack_dir = if off_idx == 0 { 1.0 } else { -1.0 };
            if eng.state.ball_in_frontcourt {
                fc_live_ticks += 1;
                let step = eng.state.play_phase_idx[off_idx];
                *step_hist.entry(step).or_insert(0) += 1;
            }

            for pos in 0..5 {
                let slot = off_idx * 5 + pos;
                let r = eng.state.team_states[off_idx].active_lineup_slots[pos];
                if r == hoops_core::ROSTER_IDX_NONE {
                    continue;
                }
                let p = &eng.state.players[usize::from(r)];
                if p.action_state == PlayerActionState::SetScreen {
                    set_screen_planted_ticks += 1;
                }
                let is_owner = eng.state.ball.owner_slot == Some(slot as u8);
                let kind = eng.player_harnesses[slot].intent.kind;
                if is_owner {
                    let d_rim = eng.geom.dist_to_rim(p.x_m, p.y_m, attack_dir);
                    if d_rim <= 3.6 {
                        poss_touched_paint = true;
                    }
                    match kind {
                        IntentKind::CallScreen => call_screen_ticks += 1,
                        IntentKind::Drive => drive_intent_ticks += 1,
                        IntentKind::PostUp => post_up_intent_ticks += 1,
                        _ => {}
                    }
                } else if eng.state.ball_in_frontcourt {
                    match kind {
                        IntentKind::SetScreen => {
                            set_screen_intent_ticks += 1;
                            let tgt = eng.player_harnesses[slot].intent.target_xy;
                            let d = (tgt[0] - p.x_m).hypot(tgt[1] - p.y_m);
                            let spd = p.vx_m_s.hypot(p.vy_m_s);
                            if d <= 1.08 {
                                set_screen_in_zone_ticks += 1;
                                if spd > 0.65 {
                                    set_screen_too_fast_ticks += 1;
                                }
                            } else {
                                set_screen_far_ticks += 1;
                            }
                        }
                        IntentKind::Cut => cut_intent_ticks += 1,
                        IntentKind::Relocate => relocate_intent_ticks += 1,
                        IntentKind::HoldSpace => hold_space_intent_ticks += 1,
                        _ => {}
                    }
                }
            }

            let in_pass_flight = eng.state.ball.ball_state == BallState::PassFlight;
            if in_pass_flight && !prev_ball_in_flight {
                pass_count_total += 1;
                poss_passes_cur += 1;
                pass_origin_fc = eng.state.ball_in_frontcourt;
                if pass_origin_fc {
                    fc_pass_count += 1;
                }
                pass_origin_slot = prev_owner_slot;
                if let Some(os) = prev_owner_slot {
                    let r = eng.state.team_states[usize::from(os) / 5].active_lineup_slots
                        [usize::from(os) % 5];
                    if r != hoops_core::ROSTER_IDX_NONE {
                        let po = &eng.state.players[usize::from(r)];
                        pass_origin_dist_rim = eng.geom.dist_to_rim(po.x_m, po.y_m, attack_dir);
                    }
                }
            }
            if !in_pass_flight && prev_ball_in_flight {
                if let (Some(from_s), Some(to_s)) = (pass_origin_slot, eng.state.ball.owner_slot) {
                    if from_s != to_s {
                        let r = eng.state.team_states[usize::from(to_s) / 5].active_lineup_slots
                            [usize::from(to_s) % 5];
                        if r != hoops_core::ROSTER_IDX_NONE {
                            let pt = &eng.state.players[usize::from(r)];
                            let to_dist = eng.geom.dist_to_rim(pt.x_m, pt.y_m, attack_dir);
                            if pass_origin_fc && pass_origin_dist_rim > 5.5 && to_dist > 5.5 {
                                perimeter_to_perimeter_passes += 1;
                            }
                        }
                        if let Some((pf, pt_prev, t_prev)) = last_pass_pair {
                            if pf == to_s
                                && pt_prev == from_s
                                && eng.state.sim_tick.saturating_sub(t_prev) <= 30
                            {
                                ping_pong_passes += 1;
                            }
                        }
                        last_pass_pair = Some((from_s, to_s, eng.state.sim_tick));
                    }
                }
            }
            prev_ball_in_flight = in_pass_flight;
            if let Some(o) = eng.state.ball.owner_slot {
                prev_owner_slot = Some(o);
            }
        }

        for ev in &sink.events {
            if matches!(ev.payload, GameRecordEventPayload::ShotReleased { .. }) {
                shots_total += 1;
            }
        }

        let records = eng.diagnostic_records();
        let mut chosen_onball: BTreeMap<String, u32> = BTreeMap::new();
        let mut cand_stats: BTreeMap<String, (u32, f64, f64, f64, f64)> = BTreeMap::new();
        for rec in records {
            if rec.decision.window_state != "open" && rec.decision.window_state != "evaluated" {
                continue;
            }
            if let Some(act) = &rec.decision.chosen_action {
                if matches!(
                    act.as_str(),
                    "pass" | "drive" | "shoot" | "call_screen" | "post_up" | "hold"
                ) {
                    *chosen_onball.entry(act.clone()).or_insert(0) += 1;
                }
            }
            for c in &rec.opportunity.top_candidates {
                if matches!(
                    c.action.as_str(),
                    "pass"
                        | "drive"
                        | "shoot"
                        | "call_screen"
                        | "post_up"
                        | "hold"
                        | "set_screen"
                        | "cut"
                        | "relocate"
                        | "hold_space"
                        | "pop_out"
                ) {
                    let entry = cand_stats
                        .entry(c.action.clone())
                        .or_insert((0, 0.0, 0.0, 0.0, 0.0));
                    entry.0 += 1;
                    entry.1 += f64::from(c.score);
                    entry.2 += f64::from(c.expected_value);
                    entry.3 += f64::from(c.coach_alignment);
                    entry.4 += f64::from(c.risk_cost);
                }
            }
        }

        let live_min = (f64::from(live_ticks) / 600.0).max(0.01);
        println!(
            "\n=== FULL TACTICAL MATCHUP: {} vs {} (seed={}, live_ticks={}, fc_ticks={}, poss={}) ===",
            home, away, seed, live_ticks, fc_live_ticks, poss_count
        );
        println!(
            "Passes: total={} ({:.1}/min), fc={}, perim->perim={} ({:.0}% of fc), ping_pong={}, passes/poss hist={:?}",
            pass_count_total,
            f64::from(pass_count_total) / live_min,
            fc_pass_count,
            perimeter_to_perimeter_passes,
            if fc_pass_count > 0 {
                100.0 * f64::from(perimeter_to_perimeter_passes) / f64::from(fc_pass_count)
            } else {
                0.0
            },
            ping_pong_passes,
            poss_pass_hist
        );
        println!(
            "Actions: shots={}, paint_touch_poss={}/{}, CallScreen_t={}, Drive_t={}, PostUp_t={}",
            shots_total,
            paint_touch_possessions,
            poss_count,
            call_screen_ticks,
            drive_intent_ticks,
            post_up_intent_ticks
        );
        println!(
            "Off-ball FC ticks: SetScreen_intent={} (far={}, in_zone={}, too_fast={}, PLANTED={}), Cut={}, Relocate={}, HoldSpace={}",
            set_screen_intent_ticks,
            set_screen_far_ticks,
            set_screen_in_zone_ticks,
            set_screen_too_fast_ticks,
            set_screen_planted_ticks,
            cut_intent_ticks,
            relocate_intent_ticks,
            hold_space_intent_ticks
        );
        println!("Tactical step histogram (FC ticks): {:?}", step_hist);
        println!("On-ball CHOSEN decisions (probe): {:?}", chosen_onball);
        println!("CANDIDATE avg scores (action: n, score, ev, coach_align, risk):");
        for (k, (n, sc, ev, ca, rk)) in &cand_stats {
            let nf = f64::from(*n).max(1.0);
            println!(
                "  {:12} n={:4}  score={:.3}  ev={:.3}  coach={:.3}  risk={:.3}",
                k,
                n,
                sc / nf,
                ev / nf,
                ca / nf,
                rk / nf
            );
        }
    }
}


#[test]
#[ignore]
fn trace_two_possessions_play_by_play() {
    let cfg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&cfg_dir).expect("load config bundle");
    let spec = bundle
        .build_match_init_spec("nba", "bay_motion_split", "boston_five_out", 42, StateHashMode::PerTickRolling)
        .expect("build spec");
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut cmds = Vec::new();
    let mut printed_poss = 0u32;
    let mut cur_poss_id = 0u32;
    let mut last_owner: Option<u8> = None;
    for _ in 0..900 {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
        if eng.state.game_phase == GamePhase::InboundSetup && eng.state.sim_tick % 3 == 0 {
            let mut moving = 0u8;
            for side in 0..2 {
                for &r in &eng.state.team_states[side].active_lineup_slots {
                    if r != hoops_core::ROSTER_IDX_NONE {
                        let pl = &eng.state.players[usize::from(r)];
                        if pl.vx_m_s.hypot(pl.vy_m_s) > 0.3 {
                            moving += 1;
                        }
                    }
                }
            }
            if printed_poss <= 3 {
                println!(
                    "t={:3} INBOUND stage={} stage_t={} moving_players={}/10",
                    eng.state.sim_tick, eng.state.inbound_sub_stage, eng.state.inbound_stage_ticks, moving
                );
            }
            continue;
        }
        if eng.state.game_phase != GamePhase::LiveBall || !eng.state.ball_in_frontcourt {
            continue;
        }
        let Some(side) = eng.state.possession_side else { continue };
        let Some(off_idx) = side.team_index() else { continue };
        if eng.state.possession_id != cur_poss_id {
            cur_poss_id = eng.state.possession_id;
            printed_poss += 1;
            if printed_poss > 4 {
                break;
            }
            let act_id = eng.coach_intents[off_idx].tactical.action_id;
            println!("\n--- POSS #{} (team={}, action_id={}, start_t={}) ---", printed_poss, off_idx, act_id, eng.state.sim_tick);
        }
        let owner = eng.state.ball.owner_slot;
        let owner_changed = owner != last_owner;
        last_owner = owner;
        if eng.state.sim_tick % 4 == 0 || owner_changed {
            let step = eng.state.play_phase_idx[off_idx];
            let sc = eng.state.shot_clock_ds.unwrap_or(0);
            let mut desc = String::new();
            for pos in 0..5 {
                let s = off_idx * 5 + pos;
                let r = eng.state.team_states[off_idx].active_lineup_slots[pos];
                let pl = &eng.state.players[usize::from(r)];
                let h = &eng.player_harnesses[s];
                let mark = if owner == Some(s as u8) { "*" } else { " " };
                desc.push_str(&format!(
                    " {}s{}:{:?}({:.1},{:.1}|{:?})",
                    mark, pos, h.intent.kind, pl.x_m, pl.y_m, pl.action_state
                ));
            }
            println!(
                "t={:3} sc={:3} step={} ball={:?}{}",
                eng.state.sim_tick, sc, step, eng.state.ball.ball_state, desc
            );
        }
    }
}


#[test]
#[ignore]
fn inspect_why_pass_wins() {
    let cfg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&cfg_dir).expect("load config bundle");
    let spec = bundle
        .build_match_init_spec("nba", "bay_motion_split", "boston_five_out", 42, StateHashMode::PerTickRolling)
        .expect("build spec");
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 1,
        to_tick: 1200,
        player_roster_idx: None,
        max_candidates: 6,
    });
    let mut cmds = Vec::new();
    for _ in 0..1200 {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    let mut shown = 0usize;
    for rec in eng.diagnostic_records() {
        if rec.decision.chosen_action.as_deref() == Some("pass") {
            shown += 1;
            if shown > 18 {
                break;
            }
            let cands: Vec<String> = rec
                .opportunity
                .top_candidates
                .iter()
                .map(|c| {
                    format!(
                        "{}(sc={:.2},ev={:.2},ca={:.2},rk={:.2})",
                        c.action, c.score, c.expected_value, c.coach_alignment, c.risk_cost
                    )
                })
                .collect();
            println!(
                "t={:4} p={} def_d={:.2} play={} | {}",
                rec.tick,
                rec.player_roster_idx,
                rec.perception.nearest_def_dist_m,
                rec.intent.active_play_id,
                cands.join(" | ")
            );
        }
    }
}

#[test]
#[ignore]
fn audit_handler_retreat_and_air_screens() {
    let cfg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&cfg_dir).expect("load config bundle");
    let spec = bundle
        .build_match_init_spec("nba", "bay_motion_split", "boston_five_out", 42, StateHashMode::PerTickRolling)
        .expect("build spec");
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut cmds = Vec::new();

    let mut handler_hold_fc_ticks = 0u32;
    let mut handler_retreat_ticks = 0u32;
    let mut handler_retreat_when_screen_near = 0u32;
    let mut planted_screens = 0u32;
    let mut air_screens_def_far = 0u32;
    let mut air_screens_h_far = 0u32;
    let mut sum_scr_h = 0.0_f64;
    let mut sum_scr_def = 0.0_f64;
    let mut printed_samples = 0u32;

    for t in 0..1600u32 {
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
        if engine.state.game_phase != GamePhase::LiveBall {
            continue;
        }
        let Some(off) = engine.state.possession_side.map(|s| s as usize) else { continue; };
        let def = 1 - off;
        let attack_dir = if off == 0 {
            if engine.state.quarter <= 2 { 1.0 } else { -1.0 }
        } else if engine.state.quarter <= 2 { -1.0 } else { 1.0 };
        let Some(h_slot) = engine.state.ball.owner_slot.map(usize::from) else {
            continue;
        };
        if h_slot / 5 != off {
            continue;
        }
        let h_r = engine.state.team_states[off].active_lineup_slots[h_slot % 5];
        if h_r == hoops_core::ROSTER_IDX_NONE {
            continue;
        }
        let hp = &engine.state.players[usize::from(h_r)];
        let in_fc = hp.x_m * attack_dir > 0.5;
        if !in_fc {
            continue;
        }
        let h_intent = engine.player_harnesses[h_slot].intent.kind;
        let v_back = -(hp.vx_m_s * attack_dir);
        let mut any_screener_near = false;
        for pos in 0..5 {
            let s = off * 5 + pos;
            if s == h_slot { continue; }
            if engine.player_harnesses[s].intent.kind == IntentKind::SetScreen
                && usize::from(engine.player_harnesses[s].intent.target_slot) == h_slot
            {
                let sr = engine.state.team_states[off].active_lineup_slots[pos];
                let sp = &engine.state.players[usize::from(sr)];
                let d_h = f64::hypot(sp.x_m - hp.x_m, sp.y_m - hp.y_m);
                if d_h < 5.5 {
                    any_screener_near = true;
                }
                if sp.action_state == PlayerActionState::SetScreen {
                    planted_screens += 1;
                    let mut h_def_d = 99.0_f64;
                    let mut h_def_xy = [0.0, 0.0];
                    for dpos in 0..5 {
                        let dr = engine.state.team_states[def].active_lineup_slots[dpos];
                        if dr == hoops_core::ROSTER_IDX_NONE { continue; }
                        let dp = &engine.state.players[usize::from(dr)];
                        let dd = f64::hypot(dp.x_m - hp.x_m, dp.y_m - hp.y_m);
                        if dd < h_def_d {
                            h_def_d = dd;
                            h_def_xy = [dp.x_m, dp.y_m];
                        }
                    }
                    let d_scr_def = f64::hypot(sp.x_m - h_def_xy[0], sp.y_m - h_def_xy[1]);
                    sum_scr_h += d_h;
                    sum_scr_def += d_scr_def;
                    if d_scr_def > 1.9 {
                        air_screens_def_far += 1;
                    }
                    if d_h > 2.8 {
                        air_screens_h_far += 1;
                    }
                    if printed_samples < 10 && (d_scr_def > 1.9 || d_h > 2.8) {
                        printed_samples += 1;
                        let stgt = engine.player_harnesses[s].intent.target_xy;
                        println!(
                            "AIR_SCREEN t={t} h=({:.1},{:.1}) h_intent={:?} h_vback={:.2} | scr=({:.1},{:.1}) tgt=({:.1},{:.1}) | h_def=({:.1},{:.1}) | d_scr_h={:.2} d_scr_def={:.2}",
                            hp.x_m, hp.y_m, h_intent, v_back, sp.x_m, sp.y_m, stgt[0], stgt[1], h_def_xy[0], h_def_xy[1], d_h, d_scr_def
                        );
                    }
                }
            }
        }
        if matches!(h_intent, IntentKind::Hold | IntentKind::CallScreen) {
            handler_hold_fc_ticks += 1;
            if v_back > 0.6 {
                handler_retreat_ticks += 1;
                if any_screener_near {
                    handler_retreat_when_screen_near += 1;
                }
            }
        }
    }
    println!(
        "HANDLER_RETREAT: hold_fc={handler_hold_fc_ticks}, retreat(v_back>0.6)={handler_retreat_ticks} ({:.1}%), when_screener_near={handler_retreat_when_screen_near}",
        if handler_hold_fc_ticks > 0 { 100.0 * handler_retreat_ticks as f64 / handler_hold_fc_ticks as f64 } else { 0.0 }
    );
    println!(
        "SCREEN_QUALITY: planted={planted_screens}, air_def_far(>1.9m)={air_screens_def_far} ({:.1}%), air_h_far(>2.8m)={air_screens_h_far} ({:.1}%), avg_d_h={:.2}m, avg_d_def={:.2}m",
        if planted_screens > 0 { 100.0 * air_screens_def_far as f64 / planted_screens as f64 } else { 0.0 },
        if planted_screens > 0 { 100.0 * air_screens_h_far as f64 / planted_screens as f64 } else { 0.0 },
        if planted_screens > 0 { sum_scr_h / planted_screens as f64 } else { 0.0 },
        if planted_screens > 0 { sum_scr_def / planted_screens as f64 } else { 0.0 },
    );
}
