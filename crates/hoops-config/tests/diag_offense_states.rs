//! Read-only diagnostic for the p1-calibration evidence step (E5).
//!
//! It measures how often the paths that the architecture describes are actually exercised in
//! real games built from `configs/`: the post-up path (`LowPost` entry + `PostBackdown`), the
//! pick-and-roll `Switch` drive marker (`pnr_read_branch == 5`, not proof of an isolation),
//! and the defensive-three-second violation that is penalised with a technical free throw.
//!
//! The test changes no engine behaviour and asserts nothing about play; it only prints counts.
//! Ignored by default so the suite totals stay unchanged. Run it with:
//!
//! ```text
//! cargo test --locked --offline --release -p hoops-config --test diag_offense_states -- --ignored --nocapture
//! ```
use std::collections::BTreeMap;
use std::path::PathBuf;

use hoops_config::*;
use hoops_core::*;

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

fn bump(totals: &mut BTreeMap<String, u64>, key: impl Into<String>, by: u64) {
    *totals.entry(key.into()).or_default() += by;
}

fn recently_observed(seen: Option<(u32, u32)>, possession: u32, tick: u32) -> bool {
    matches!(seen, Some((id, at)) if id == possession && at < tick && tick - at <= 40)
}

#[test]
fn shot_context_uses_only_prior_observations_from_the_same_possession() {
    assert!(recently_observed(Some((5, 60)), 5, 100));
    assert!(!recently_observed(Some((5, 59)), 5, 100));
    assert!(!recently_observed(Some((5, 100)), 5, 100));
    assert!(!recently_observed(Some((5, 101)), 5, 100));
    assert!(!recently_observed(Some((4, 99)), 5, 100));
    assert!(!recently_observed(None, 5, 100));
}

#[test]
#[ignore = "read-only diagnostic; prints counts only"]
fn diag_post_switch_and_def_three_seconds_usage() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let rim_x_abs = bundle.nba_ruleset.court.length_m * 0.5 - bundle.nba_ruleset.court.rim_offset_m;
    for seed in [33u64, 34, 35] {
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                seed,
                StateHashMode::Disabled,
            )
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
        let mut cmds = Vec::new();
        let mut last_post_tick = [None; 30];
        let mut last_switch_tick = [None; 30];
        let mut previous_branch = [None; 2];
        let mut post_catches = 0u64;
        let mut shots = 0u64;
        let mut post_shots = 0u64;
        let mut switch_shots = 0u64;
        let mut tick = 0;
        let mut prev_owner: Option<u8> = None;
        let mut finished = false;
        for _ in 0..600_000 {
            cmds.clear();
            let possession_before_step = eng.state.possession_id;
            let event_start = sink.events.len();
            let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
            for ev in &sink.events[event_start..] {
                if let GameRecordEventPayload::ShotReleased {
                    shooter_roster_idx, ..
                } = &ev.payload
                {
                    shots += 1;
                    let r = usize::from(*shooter_roster_idx);
                    post_shots += u64::from(recently_observed(
                        last_post_tick[r],
                        possession_before_step,
                        ev.tick,
                    ));
                    switch_shots += u64::from(recently_observed(
                        last_switch_tick[r],
                        possession_before_step,
                        ev.tick,
                    ));
                }
            }
            match st {
                StepStatus::Finished { tick: at } => {
                    tick = at;
                    finished = eng.state.end_reason == Some(GameEndReason::Normal);
                    break;
                }
                StepStatus::TickCompleted { tick: at, .. } => tick = at,
                StepStatus::Aborted { .. } => break,
                _ => continue,
            }
            let s = &eng.state;
            if s.game_phase != GamePhase::LiveBall {
                prev_owner = None;
                continue;
            }
            let Some(side) = s.possession_side else {
                continue;
            };
            let off = match side {
                CommandSide::Home => 0usize,
                _ => 1usize,
            };
            // `ball.owner_slot` is the global 0..=9 player slot: 0..=4 home, 5..=9 away.
            let Some(slot) = s.ball.owner_slot else {
                prev_owner = None;
                continue;
            };
            let (slot_side, lineup_idx) = if slot < 5 {
                (0usize, usize::from(slot))
            } else {
                (1usize, usize::from(slot - 5))
            };
            if slot_side != off {
                prev_owner = None;
                continue;
            }
            let roster = usize::from(s.team_states[off].active_lineup_slots[lineup_idx]);
            let p = &s.players[roster];
            let act = format!("{:?}", p.action_state);
            bump(&mut totals, format!("handler_action_ticks/{act}"), 1);
            if act == "PostBackdown" {
                last_post_tick[roster] = Some((s.possession_id, tick));
            }
            // A catch (new control) close to the rim in the lane counts as a post-entry candidate.
            if prev_owner != Some(slot) && act == "Catch" {
                let attack_dir = if off == 0 { 1.0 } else { -1.0 };
                let dx = p.x_m - attack_dir * rim_x_abs;
                let d_rim = (dx * dx + p.y_m * p.y_m).sqrt();
                if d_rim <= 4.5 && p.y_m.abs() <= 2.4 {
                    post_catches += 1;
                }
            }
            prev_owner = Some(slot);
            let branch = s.pnr_read_branch[off];
            if branch == 5 {
                bump(&mut totals, "switch_branch_ticks", 1);
                if previous_branch[off] != Some((s.possession_id, 5)) {
                    bump(&mut totals, "switch_branch_edges", 1);
                    last_switch_tick[roster] = Some((s.possession_id, tick));
                }
            }
            previous_branch[off] = Some((s.possession_id, branch));
        }
        assert!(finished, "seed {seed} did not finish normally");
        for ev in &sink.events {
            match &ev.payload {
                GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                    if *rule_code == 0x0006 =>
                {
                    bump(&mut totals, "VIO_DEF_3S", 1);
                }
                GameRecordEventPayload::FreeThrowResolved {
                    is_technical_or_flagrant,
                    ..
                } if *is_technical_or_flagrant != 0 => {
                    bump(&mut totals, "tech_or_flagrant_ft", 1);
                }
                _ => {}
            }
        }
        bump(&mut totals, "shots", shots);
        bump(&mut totals, "shots_within_40t_of_PostBackdown", post_shots);
        bump(
            &mut totals,
            "shots_within_40t_of_switch_branch_handler",
            switch_shots,
        );
        bump(&mut totals, "post_entry_candidates", post_catches);
        bump(&mut totals, "games", 1);
        bump(&mut totals, "ticks", u64::from(tick));
        println!(
            "seed {seed}: ticks={tick} shots={shots} post_shots={post_shots} switch_shots={switch_shots} post_entry_candidates={post_catches}"
        );
    }
    for (k, v) in &totals {
        println!("{k}={v}");
    }
}

/// Read-only: is the `Switch` coverage read reachable with public court geometry?
/// For every frontcourt live tick with a handler, every team-mate within 4 m is offered as the
/// "screener" to `observe_pnr_coverage`, so the tally is independent of the engine's own
/// active-screen registration window. Also records the assigned defender's height edge on the
/// handler at drive starts with a ready screen.
#[test]
#[ignore = "read-only diagnostic; prints counts only"]
fn diag_switch_coverage_read_reachability() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    for seed in [33u64, 34, 35] {
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                seed,
                StateHashMode::Disabled,
            )
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
        let mut cmds = Vec::new();
        let mut prev_action = [PlayerActionState::Idle; 30];
        let mut prev_ready = [0u8; 2];
        // (handler slot, assigned defender slot) remembered while the same handler keeps the ball.
        let mut guard_of: [Option<(u8, u8)>; 2] = [None; 2];
        // Runtime roster indices are global 15-player blocks: home 0..15, away 15..30.
        let mut heights = [0.0f64; 30];
        for (i, p) in spec.home_team.players.iter().enumerate() {
            heights[i] = p.physical.height_cm;
        }
        for (i, p) in spec.away_team.players.iter().enumerate() {
            heights[15 + i] = p.physical.height_cm;
        }
        // (event tick, handler roster, arm, sign): first handler event within 40 ticks is tallied.
        let mut pending: Vec<(u32, u8, &'static str, &'static str)> = Vec::new();
        let mut control_sampled = [false; 30];
        let mut iso_was_open = [false; 2];
        for _ in 0..600_000 {
            let event_start = sink.events.len();
            let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
            if !matches!(st, StepStatus::TickCompleted { .. }) {
                break;
            }
            let s = &eng.state;
            let now = s.sim_tick;
            pending.retain(|(at, r, arm, sign)| {
                if now > at + 40 {
                    bump(
                        &mut totals,
                        format!("{arm}/{sign}/first=none_within_40t"),
                        1,
                    );
                    return false;
                }
                for ev in &sink.events[event_start..] {
                    if ev.tick < *at {
                        continue;
                    }
                    let (kind, extra) = match &ev.payload {
                        GameRecordEventPayload::PassReleased {
                            passer_roster_idx, ..
                        } if *passer_roster_idx == *r => ("pass".to_string(), String::new()),
                        GameRecordEventPayload::ShotReleased {
                            shooter_roster_idx,
                            release_zone,
                            ..
                        } if *shooter_roster_idx == *r => {
                            ("shot".to_string(), format!("/zone_{release_zone}"))
                        }
                        GameRecordEventPayload::TurnoverCommitted {
                            offender_roster_idx,
                            ..
                        } if *offender_roster_idx == *r => ("turnover".to_string(), String::new()),
                        _ => continue,
                    };
                    let fast = if ev.tick - *at <= 25 {
                        "/within_2.5s"
                    } else {
                        ""
                    };
                    bump(
                        &mut totals,
                        format!("{arm}/{sign}/first={kind}{extra}{fast}"),
                        1,
                    );
                    return false;
                }
                true
            });
            if s.game_phase != GamePhase::LiveBall || !s.ball_in_frontcourt {
                guard_of = [None; 2];
                continue;
            }
            let Some(side) = s.possession_side else {
                continue;
            };
            let off = match side {
                CommandSide::Home => 0usize,
                _ => 1usize,
            };
            let def = 1 - off;
            let attack_dir = if off == 0 { 1.0 } else { -1.0 };
            let Some(slot) = s.ball.owner_slot else {
                guard_of = [None; 2];
                continue;
            };
            let (slot_side, h_idx) = if slot < 5 {
                (0usize, usize::from(slot))
            } else {
                (1usize, usize::from(slot - 5))
            };
            if slot_side != off {
                continue;
            }
            if guard_of[off].is_some_and(|(prev_slot, _)| prev_slot != h_idx as u8) {
                guard_of[off] = None;
            }
            let lineup = s.team_states[off].active_lineup_slots;
            let handler_r = usize::from(lineup[h_idx]);
            let h = &s.players[handler_r];
            let drive_start = h.action_state == PlayerActionState::Drive
                && prev_action[handler_r] != PlayerActionState::Drive;
            if drive_start {
                if let Some(pos) = pending
                    .iter()
                    .position(|(_, r, _, _)| *r == handler_r as u8)
                {
                    let (_, _, arm, sign) = pending.remove(pos);
                    bump(&mut totals, format!("{arm}/{sign}/first=drive"), 1);
                }
            }
            prev_action[handler_r] = h.action_state;
            let ready = s.screen_ready_ticks[off] >= 2;
            let team = if off == 0 { "home" } else { "away" };
            let iso_open = eng.intent.switch_iso[off].ticks_left > 0;
            let iso_key = format!("{team}/switch_iso_open_ticks");
            if iso_open {
                bump(&mut totals, iso_key, 1);
            }
            if iso_open && !iso_was_open[off] {
                bump(
                    &mut totals,
                    format!(
                        "{team}/switch_iso_openings/{}",
                        if eng.intent.switch_iso[off].small_vs_big {
                            "small_vs_big"
                        } else {
                            "big_vs_small"
                        }
                    ),
                    1,
                );
            }
            iso_was_open[off] = iso_open;
            let arm = if off == 0 {
                "ctrl_vs_drop"
            } else {
                "after_switch_vs_switch_all"
            };
            control_sampled[handler_r] = false;
            if ready {
                bump(&mut totals, format!("{team}/screen_ready_ticks"), 1);
            }
            // Assigned defender of the handler: matchups[def_slot] = off_slot.
            let assigned = s.defense_plans[def]
                .matchups()
                .iter()
                .position(|&m| m == h_idx as u8);
            if let Some(d_idx) = assigned {
                let d_r = usize::from(s.team_states[def].active_lineup_slots[d_idx]);
                let d = ((s.players[d_r].x_m - h.x_m).powi(2)
                    + (s.players[d_r].y_m - h.y_m).powi(2))
                .sqrt();
                if (heights[d_r] - heights[handler_r]).abs() >= 14.0 {
                    let bucket = if d <= 2.0 {
                        "assigned_mismatch_within_2m"
                    } else if d <= 2.6 {
                        "assigned_mismatch_2.0-2.6m"
                    } else {
                        "assigned_mismatch_beyond_2.6m"
                    };
                    bump(&mut totals, format!("{team}/{bucket}"), 1);
                }
            }
            if let Some(d_idx) = assigned {
                let d_r = usize::from(s.team_states[def].active_lineup_slots[d_idx]);
                let diff = heights[d_r] - heights[handler_r];
                if diff.abs() >= 14.0 {
                    bump(
                        &mut totals,
                        format!("{team}/handler_mismatch_ge14cm_ticks"),
                        1,
                    );
                }
                // A change of the assigned guard while the same handler keeps the ball is an
                // on-ball switch (or a scramble back); a pass resets `guard_of`.
                if let Some((prev_slot, prev_def)) = guard_of[off] {
                    if prev_slot == h_idx as u8 && prev_def != d_idx as u8 {
                        let prev_r =
                            usize::from(s.team_states[def].active_lineup_slots[prev_def as usize]);
                        let new_r = usize::from(s.team_states[def].active_lineup_slots[d_idx]);
                        let size_change = heights[new_r] - heights[prev_r];
                        let sign = if size_change >= 7.0 {
                            "bigger"
                        } else if size_change <= -7.0 {
                            "smaller"
                        } else {
                            "same_size"
                        };
                        bump(
                            &mut totals,
                            format!("{team}/guard_change_while_holding/{sign}"),
                            1,
                        );
                        if ready {
                            bump(
                                &mut totals,
                                format!("{team}/guard_change_while_holding/screen_ready/{sign}"),
                                1,
                            );
                        }
                        if sign != "same_size" {
                            pending.retain(|(_, r, _, _)| *r != handler_r as u8);
                            pending.push((now, handler_r as u8, arm, sign));
                            bump(&mut totals, format!("{arm}/{sign}/pushed"), 1);
                        }
                    }
                }
                // Control arm: a deterministic sample of ordinary handler ticks.
                if now.is_multiple_of(50) && !control_sampled[handler_r] {
                    control_sampled[handler_r] = true;
                    pending.retain(|(_, r, _, _)| *r != handler_r as u8);
                    pending.push((now, handler_r as u8, arm, "control"));
                }
                guard_of[off] = Some((h_idx as u8, d_idx as u8));
            } else {
                guard_of[off] = None;
            }
            let defenders = s.team_states[def]
                .active_lineup_slots
                .map(|d| s.players.get(usize::from(d)).map(|p| (p.x_m, p.y_m)));
            for (o_idx, &r) in lineup.iter().enumerate() {
                if r == ROSTER_IDX_NONE || o_idx == h_idx {
                    continue;
                }
                let m = &s.players[usize::from(r)];
                let gap = ((m.x_m - h.x_m).powi(2) + (m.y_m - h.y_m).powi(2)).sqrt();
                if gap >= 4.0 {
                    continue;
                }
                let bucket = if gap < 1.5 {
                    "gap<1.5"
                } else if gap < 2.4 {
                    "gap1.5-2.4"
                } else if gap < 3.0 {
                    "gap2.4-3.0"
                } else {
                    "gap3.0-4.0"
                };
                let set_screen = m.action_state == PlayerActionState::SetScreen;
                if set_screen {
                    bump(&mut totals, format!("{team}/set_screen_mate/{bucket}"), 1);
                }
                let obs = match hoops_core::tactics::observe_pnr_coverage(
                    (h.x_m, h.y_m),
                    (m.x_m, m.y_m),
                    &defenders,
                    attack_dir,
                ) {
                    Some(PnrCoverageKind::Switch) => "Switch",
                    Some(PnrCoverageKind::Drop) => "Drop",
                    Some(PnrCoverageKind::Blitz) => "Blitz",
                    Some(PnrCoverageKind::HighShowAndRecover) => "HighShow",
                    Some(PnrCoverageKind::Ice) => "Ice",
                    None => "None",
                };
                bump(&mut totals, format!("{team}/obs/{obs}/{bucket}"), 1);
                if set_screen {
                    bump(
                        &mut totals,
                        format!("{team}/obs_set_screen/{obs}/{bucket}"),
                        1,
                    );
                }
            }
            // Drive start with a ready screen: the only place branch 5 can be written.
            if drive_start {
                bump(&mut totals, format!("{team}/drive_starts"), 1);
                if prev_ready[off] >= 2 {
                    bump(&mut totals, format!("{team}/drive_starts_screen_ready"), 1);
                    bump(
                        &mut totals,
                        format!(
                            "{team}/drive_starts_screen_ready/corridor_{}",
                            s.active_drive_corridor
                        ),
                        1,
                    );
                    bump(
                        &mut totals,
                        format!("{team}/drive_ready/branch_{}", s.pnr_read_branch[off]),
                        1,
                    );
                }
            }
            prev_ready[off] = s.screen_ready_ticks[off];
        }
    }
    for (k, v) in &totals {
        println!("{k}={v}");
    }
}
