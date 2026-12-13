//! Read-only full-match baseline over the shipped Boston configuration.
//! Run: cargo test --release -p hoops-config --test motion_baseline -- --ignored --nocapture
use std::collections::BTreeMap;
#[cfg(feature = "baseline-probe")]
use std::collections::BTreeSet;
use std::path::PathBuf;

use hoops_config::ConfigBundle;
#[cfg(feature = "baseline-probe")]
use hoops_core::engine::baseline_probe::{ProbeGuard, ProbeTrace};
use hoops_core::rules::attack_direction;
use hoops_core::*;

#[derive(Clone, Copy)]
struct ShotStart {
    x: f64,
    y: f64,
    speed: f64,
    facing_error: f64,
    windup: u8,
    catch_and_shoot: bool,
    action_state: u8,
}

#[derive(Default)]
struct ShotStats {
    started: u64,
    released: u64,
    interrupted: u64,
    speed: Vec<f64>,
    facing_error: Vec<f64>,
    displacement: Vec<f64>,
    by_zone: [u64; 8],
    catch_and_shoot: u64,
    groups: BTreeMap<(u8, bool, u8), ShotGroupStats>,
}

#[derive(Default)]
struct ShotGroupStats {
    speed: Vec<f64>,
    facing_error: Vec<f64>,
    displacement: Vec<f64>,
    n: u64,
}

fn quantile(values: &mut [f64], q: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * q).round() as usize]
}

#[test]
#[ignore = "read-only full-game baseline; prints deterministic configured-match diagnostics"]
fn boston_motion_baseline() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap();
    let bundle = ConfigBundle::load_from_dir(&root).unwrap();
    let mut total = ShotStats::default();
    #[cfg(feature = "baseline-probe")]
    let mut probe_totals = ProbeTrace::default();
    let mut total_ticks = 0u64;
    let mut total_events = 0u64;
    let mut total_ground_prep_kinematic_ticks = 0u64;
    let mut drive_starts_with_screen = 0u64;
    let mut drives_not_ready = 0u64;
    let mut event_types = BTreeMap::<u8, u64>::new();
    let mut rows = Vec::new();

    for seed in [33_u64, 34, 35] {
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                seed,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        #[cfg(feature = "baseline-probe")]
        let probe = ProbeGuard::begin();
        let mut commands = Vec::new();
        let mut pending: [Option<ShotStart>; 30] = [None; 30];
        let mut shots = ShotStats::default();
        let mut last_drive = [false; 10];
        let mut game_drives = 0u64;
        let mut game_unready = 0u64;
        let mut game_ground_prep_kinematic_ticks = 0u64;
        let mut final_tick = 0u32;
        let initial_events = sink.events.len();

        for _ in 0..40_000 {
            let side = engine
                .state
                .possession_side
                .and_then(|s| s.team_index())
                .unwrap_or(0);
            let ready = engine.state.screen_ready_ticks[side];
            let has_set_screen = engine.state.team_states[side]
                .active_lineup_slots
                .iter()
                .any(|&r| {
                    r != ROSTER_IDX_NONE
                        && engine.state.players[usize::from(r)].action_state
                            == PlayerActionState::SetScreen
                });
            for slot in 0..10 {
                let team = slot / 5;
                let roster = engine.state.team_states[team].active_lineup_slots[slot % 5];
                let driving = engine.state.ball.owner_slot == Some(slot as u8)
                    && roster != ROSTER_IDX_NONE
                    && engine.state.players[usize::from(roster)].action_state
                        == PlayerActionState::Drive;
                if driving && !last_drive[slot] && team == side && has_set_screen {
                    game_drives += 1;
                    if ready < 2 {
                        game_unready += 1;
                    }
                }
                last_drive[slot] = driving;
            }

            if engine.state.shot_lifecycle.phase == ShotPhase::GroundPrep {
                game_ground_prep_kinematic_ticks += 1;
            }

            if let Some(owner_slot) = engine.state.ball.owner_slot {
                let team = usize::from(owner_slot) / 5;
                let roster =
                    engine.state.team_states[team].active_lineup_slots[usize::from(owner_slot) % 5];
                if roster != ROSTER_IDX_NONE {
                    let player = engine.state.players[usize::from(roster)];
                    if engine
                        .state
                        .ball
                        .pending_release
                        .is_some_and(|p| p.shooter_roster_idx == roster)
                        && pending[usize::from(roster)].is_none()
                    {
                        let attack = attack_direction(engine.state.quarter, team);
                        let rim = engine.geom.rim_xy(attack);
                        let angle = (rim.1 - player.y_m).atan2(rim.0 - player.x_m);
                        let delta = angle - player.facing_rad;
                        let facing_error = delta.sin().atan2(delta.cos()).abs();
                        let catch_and_shoot = engine
                            .state
                            .ball
                            .pending_release
                            .unwrap()
                            .is_catch_and_shoot;
                        pending[usize::from(roster)] = Some(ShotStart {
                            x: player.x_m,
                            y: player.y_m,
                            speed: player.vx_m_s.hypot(player.vy_m_s),
                            facing_error,
                            windup: player.shot_windup_ticks,
                            catch_and_shoot,
                            action_state: player.action_state as u8,
                        });
                        shots.started += 1;
                    }
                }
            }

            let event_start = sink.events.len();
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            total_ticks += 1;
            final_tick = engine.state.sim_tick;
            for event in &sink.events[event_start..] {
                match &event.payload {
                    GameRecordEventPayload::ShotReleased {
                        shooter_roster_idx,
                        release_x_mm,
                        release_y_mm,
                        release_zone,
                        ..
                    } => {
                        let idx = usize::from(*shooter_roster_idx);
                        if let Some(start) = pending[idx].take() {
                            shots.released += 1;
                            shots.speed.push(start.speed);
                            shots.facing_error.push(start.facing_error);
                            let displacement = (f64::from(*release_x_mm) / 1000.0 - start.x)
                                .hypot(f64::from(*release_y_mm) / 1000.0 - start.y);
                            shots.displacement.push(displacement);
                            let group = shots
                                .groups
                                .entry((start.action_state, start.catch_and_shoot, *release_zone))
                                .or_default();
                            group.n += 1;
                            group.speed.push(start.speed);
                            group.facing_error.push(start.facing_error);
                            group.displacement.push(displacement);
                            shots.catch_and_shoot += u64::from(start.catch_and_shoot);
                            shots.by_zone[usize::from(*release_zone).min(7)] += 1;
                            let _windup = start.windup;
                        }
                    }
                    _ => {
                        *event_types
                            .entry(event.payload.event_type_code())
                            .or_default() += 1
                    }
                }
            }
            if engine.state.ball.pending_release.is_none() {
                for item in &mut pending {
                    if item.take().is_some() {
                        shots.interrupted += 1;
                    }
                }
            }
            if matches!(
                status,
                StepStatus::Finished { .. } | StepStatus::Aborted { .. }
            ) {
                break;
            }
        }

        total.started += shots.started;
        total.released += shots.released;
        total.interrupted += shots.interrupted;
        total.catch_and_shoot += shots.catch_and_shoot;
        total.speed.extend(shots.speed);
        total.facing_error.extend(shots.facing_error);
        total.displacement.extend(shots.displacement);
        for (key, group) in shots.groups {
            let dst = total.groups.entry(key).or_default();
            dst.n += group.n;
            dst.speed.extend(group.speed);
            dst.facing_error.extend(group.facing_error);
            dst.displacement.extend(group.displacement);
        }
        for (dst, src) in total.by_zone.iter_mut().zip(shots.by_zone) {
            *dst += src;
        }
        drive_starts_with_screen += game_drives;
        drives_not_ready += game_unready;
        total_events += sink.events.len() as u64 - initial_events as u64;
        total_ground_prep_kinematic_ticks += game_ground_prep_kinematic_ticks;
        rows.push((
            seed,
            final_tick,
            shots.started,
            shots.released,
            shots.interrupted,
            game_drives,
            game_unready,
        ));
        #[cfg(feature = "baseline-probe")]
        {
            let trace = probe.finish();
            assert!(
                !trace.movement.is_empty(),
                "seed {seed} movement trace empty"
            );
            assert!(
                !trace.decisions.is_empty(),
                "seed {seed} decision trace empty"
            );
            assert!(!trace.screens.is_empty(), "seed {seed} screen trace empty");
            assert!(!trace.ticks.is_empty(), "seed {seed} tick trace empty");
            probe_totals.movement.extend(trace.movement);
            probe_totals.decisions.extend(trace.decisions);
            probe_totals.shots.extend(trace.shots);
            probe_totals.screens.extend(trace.screens);
            probe_totals.ticks.extend(trace.ticks);
        }
        assert_eq!(
            engine.state.end_reason,
            Some(GameEndReason::Normal),
            "seed {seed} did not finish normally"
        );
    }

    let started = total.started.max(1) as f64;
    let (speed50, speed90) = (
        quantile(&mut total.speed, 0.5),
        quantile(&mut total.speed, 0.9),
    );
    let (dist50, dist90) = (
        quantile(&mut total.displacement, 0.5),
        quantile(&mut total.displacement, 0.9),
    );
    let (face50, face90) = (
        quantile(&mut total.facing_error, 0.5),
        quantile(&mut total.facing_error, 0.9),
    );
    eprintln!("revision=66a5511c9b12e1fe3ada8b4d27ef282bc6284182 configs=boston_five_out,mile_high_hub rules=nba seeds=33,34,35 ticks={total_ticks} events={total_events}");
    eprintln!("per_game={rows:?}");
    eprintln!("shot_intents={} released={} release_rate_pct={:.2} interrupted={} interruption_rate_pct={:.2} catch_and_shoot={} zones={:?}", total.started,total.released,100.0*total.released as f64/started,total.interrupted,100.0*total.interrupted as f64/started,total.catch_and_shoot,total.by_zone);
    eprintln!("shot_start_speed_m_s_p50={speed50:.3} p90={speed90:.3} start_to_release_displacement_m_p50={dist50:.3} p90={dist90:.3} facing_error_rad_p50={face50:.3} p90={face90:.3}");
    for ((action, catch, zone), mut group) in total.groups {
        let speed50 = quantile(&mut group.speed, 0.5);
        let speed90 = quantile(&mut group.speed, 0.9);
        let distance50 = quantile(&mut group.displacement, 0.5);
        let distance90 = quantile(&mut group.displacement, 0.9);
        let facing50 = quantile(&mut group.facing_error, 0.5);
        let facing90 = quantile(&mut group.facing_error, 0.9);
        eprintln!("shot_group action_state={action} catch_and_shoot={catch} release_zone={zone} n={} speed_p50_p90={speed50:.3}/{speed90:.3} displacement_p50_p90={distance50:.3}/{distance90:.3} facing_error_rad_p50_p90={facing50:.3}/{facing90:.3}", group.n);
    }
    eprintln!("ground_prep_kinematic_ticks={total_ground_prep_kinematic_ticks}");
    eprintln!("drive_starts_with_active_set_screen={drive_starts_with_screen} ready_lt2={drives_not_ready} not_ready_rate_pct={:.2}",100.0*drives_not_ready as f64/drive_starts_with_screen.max(1) as f64);
    eprintln!("event_type_counts={event_types:?}");
    #[cfg(feature = "baseline-probe")]
    eprintln!(
        "probe_samples movement={} decisions={} shots={} screens={} ticks={}",
        probe_totals.movement.len(),
        probe_totals.decisions.len(),
        probe_totals.shots.len(),
        probe_totals.screens.len(),
        probe_totals.ticks.len(),
    );
}
