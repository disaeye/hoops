mod lab_cli;
mod slice_cli;

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use clap::{Parser, Subcommand};
use hoops_audit::{
    bisect_hash_traces, dataset_presets, evaluate_realism_batch, lint_match, run_calibration_check,
    run_calibration_suite, run_paired_ab, CalibrationDataset,
};
use hoops_config::{ConfigBundle, PolicyProfile};
use hoops_core::execution_hooks::{MatchPolicies, PolicyRegistry};
use hoops_core::*;
use hoops_output::{
    encode_raw_stream, encode_soa_zstd_archive_with_coach_sidecars, format_clock_zh,
    HReplayContainer, Hps1Header, LiveBoxScoreState, PbpZhContext, StreamVisibility,
    TacticalPbpNarrator,
};

#[derive(Parser)]
#[command(
    name = "hoops-cli",
    about = "Hoops deterministic basketball engine CLI"
)]
struct Cli {
    #[arg(long, default_value = "configs")]
    configs_dir: PathBuf,
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a simulation and export frames/events/.hreplay/summary
    Run {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long)]
        max_ticks: Option<usize>,
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Optional native policy profile; legacy replay archives cannot store it.
        #[arg(long, conflicts_with = "out_dir")]
        policy_profile: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        hash_chain: bool,
    },
    /// Generate a frozen HTR1 hash trace and optional raw MatchInitSpec for WASM parity
    TraceHashes {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 200)]
        ticks: usize,
        /// Fail unless the match reaches a normal finish within the tick limit
        #[arg(long)]
        require_finished: bool,
        #[arg(long)]
        out_htr: PathBuf,
        #[arg(long)]
        out_spec: Option<PathBuf>,
        /// Export the accepted commands for WASM replay (one canonical command per JSON entry).
        #[arg(long)]
        out_commands: Option<PathBuf>,
        /// Also write an `EngineCheckpointSnapshotV2` after construction and whenever
        /// the engine's `sim_tick` reaches a multiple of N, i.e. the state right before
        /// that tick runs (plus an `anchors.json` manifest), for sharded WASM verification.
        #[arg(long, requires = "out_checkpoints")]
        checkpoint_every: Option<u32>,
        #[arg(long)]
        out_checkpoints: Option<PathBuf>,
    },
    /// Binary-search two HTR1 files for first diverged tick
    Bisect {
        #[arg(long)]
        a: PathBuf,
        #[arg(long)]
        b: PathBuf,
    },
    /// Run Layer-1 physics/invariant linter
    Lint {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long)]
        max_ticks: Option<usize>,
        /// Fail unless the match reaches a normal finish within the tick limit
        #[arg(long)]
        require_finished: bool,
    },
    /// Run Layer-2 paired A/B or Layer-3 realism batch audit
    Audit {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 4)]
        games: usize,
        #[arg(long, default_value_t = 11)]
        exp_id: u64,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        variant_home_pace: Option<u8>,
    },
    /// Run calibration check (report-only by default; pass --strict for G3 release gate)
    Calibrate {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 4)]
        games: usize,
        #[arg(long, default_value_t = 11)]
        exp_id: u64,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// Dataset split: custom | dev | regression | validation | holdout
        #[arg(long, default_value = "custom")]
        dataset: String,
        /// Exit non-zero if any G3 statistical target range fails (default: report-only)
        #[arg(long, default_value_t = false)]
        strict: bool,
    },
    /// Run read-only 5-stage decision diagnostic probe over a tick window
    Diagnose {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value = "boston_five_out")]
        home: String,
        #[arg(long, default_value = "mile_high_hub")]
        away: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 0)]
        from_tick: u32,
        #[arg(long, default_value_t = 300)]
        to_tick: u32,
        /// Optional roster index filter (0..30)
        #[arg(long)]
        player: Option<u8>,
        /// Emit machine-readable JSON instead of human-readable 5-stage trace
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Record a match or extract an indexed slice as a standalone file
    SliceExport(slice_cli::ExportArgs),
    /// Replay one physical slice, optionally overriding team fallback policies
    SliceReplay(slice_cli::ReplayArgs),
    /// Compare two policy selections at the same slice boundary and seed
    SliceDiff(slice_cli::DiffArgs),
    /// Generate a blinded A/B comparison pack (manifest.json + slot_0/slot_1 .hframes.zst)
    BlindPack(slice_cli::BlindPackArgs),
    /// Verify continuous, chained and independent replay against the archive
    VerifyChain(slice_cli::VerifyArgs),
    /// Run a Basketball Lab 1v1/2v2/3v3/5v5 zero-fork sandbox scenario JSON
    LabRun(lab_cli::LabRunArgs),
    /// Throughput benchmark (headless vs FullTrace)
    Bench {
        #[arg(long, default_value = "nba")]
        rule: String,
        #[arg(long, default_value_t = 5000)]
        ticks: usize,
    },
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Commands::SliceExport(args) => slice_cli::report(slice_cli::export(args, &cli.configs_dir)),
        Commands::SliceReplay(args) => slice_cli::report(slice_cli::replay(args)),
        Commands::SliceDiff(args) => slice_cli::report_diff(slice_cli::diff(args)),
        Commands::BlindPack(args) => {
            slice_cli::report(slice_cli::blind_pack(args, &cli.configs_dir))
        }
        Commands::VerifyChain(args) => slice_cli::report(slice_cli::verify(args)),
        Commands::LabRun(args) => lab_cli::report(lab_cli::run(args, &cli.configs_dir)),
        Commands::Bisect { a, b } => {
            let ba = fs::read(&a).expect("failed to read -a HTR1");
            let bb = fs::read(&b).expect("failed to read -b HTR1");
            let ha = HashTraceV1::from_bytes(&ba).expect("invalid -a HTR1");
            let hb = HashTraceV1::from_bytes(&bb).expect("invalid -b HTR1");
            let rep = bisect_hash_traces(&ha, &hb);
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if rep.diverged {
                std::process::exit(2);
            }
        }
        Commands::Run {
            rule,
            home,
            away,
            seed,
            max_ticks,
            out_dir,
            policy_profile,
            hash_chain,
        } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let mode = if hash_chain {
                StateHashMode::PerTickRolling
            } else {
                StateHashMode::Disabled
            };
            let spec = bundle
                .build_production_match_init_spec(&rule, &home, &away, seed, mode)
                .expect("build init spec");
            let mut sink = VecSimSink::default();
            let policies = if let Some(path) = policy_profile {
                match PolicyProfile::load(&path)
                    .and_then(|profile| profile.compile(&spec, PolicyRegistry::default()))
                {
                    Ok(policies) => policies,
                    Err(error) => {
                        eprintln!("policy profile {}: {error}", path.display());
                        std::process::exit(2);
                    }
                }
            } else {
                MatchPolicies::default()
            };
            let mut eng = SimulationEngine::new_with_policies(&spec, &mut sink, policies)
                .expect("init engine");
            let mut cmds = Vec::new();
            let limit = max_ticks.unwrap_or(50_000);
            for _ in 0..limit {
                let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
                if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                    break;
                }
            }

            let hdr = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
            let mut boxs = LiveBoxScoreState::from_init_spec(&spec);
            let mut ei = 0usize;
            for f in &sink.public_frames {
                boxs.on_frame(f);
                while ei < sink.events.len() && sink.events[ei].tick <= f.tick {
                    boxs.apply_event(&sink.events[ei]);
                    ei += 1;
                }
            }
            while ei < sink.events.len() {
                boxs.apply_event(&sink.events[ei]);
                ei += 1;
            }
            let mut pbp_context = PbpZhContext::default();
            let pbp_lines: Vec<String> = sink
                .events
                .iter()
                .map(|ev| pbp_context.render(&hdr, ev))
                .collect();
            if let Some(dir) = out_dir {
                fs::create_dir_all(&dir).expect("mkdir out_dir");
                fs::write(dir.join("header.hps1"), hdr.to_bytes()).unwrap();
                fs::write(
                    dir.join("stream.hrw1"),
                    encode_raw_stream(&sink.public_frames, None, &sink.events),
                )
                .unwrap();
                let zstd_arc = encode_soa_zstd_archive_with_coach_sidecars(
                    &hdr,
                    &sink.public_frames,
                    &sink.events,
                    &sink.self_coach_frames,
                    3,
                )
                .unwrap();
                fs::write(dir.join("frames.hframes.zst"), zstd_arc).unwrap();
                let hreplay = HReplayContainer {
                    manifest: ReplayManifest {
                        init_spec: spec,
                        applied_commands: cmds,
                        verification: None,
                    },
                    hash_trace: None,
                };
                fs::write(dir.join("match.hreplay"), hreplay.to_bytes()).unwrap();
                fs::write(
                    dir.join("boxscore.json"),
                    serde_json::to_string_pretty(&boxs).unwrap(),
                )
                .unwrap();
                fs::write(dir.join("pbp_zh.txt"), pbp_lines.join("\n")).unwrap();
                // Post-game narrative: 30 ds segments with dead-ball text (ARCH §10.5).
                let narrative_lines: Vec<String> = TacticalPbpNarrator::narrate(&hdr, &sink.events)
                    .iter()
                    .map(|seg| {
                        format!(
                            "[#{:03}] [{}] {}",
                            seg.index,
                            format_clock_zh(seg.quarter, seg.game_clock_ds),
                            seg.summary
                        )
                    })
                    .collect();
                fs::write(dir.join("pbp_narrative_zh.txt"), narrative_lines.join("\n")).unwrap();
            }

            let summary = serde_json::json!({
                "ticks": sink.public_frames.len(),
                "events": sink.events.len(),
                "score_home": eng.state.team_states[0].score_official_override.unwrap_or(eng.state.team_states[0].score_on_court),
                "score_away": eng.state.team_states[1].score_official_override.unwrap_or(eng.state.team_states[1].score_on_court),
                "final_rolling_hash": hex::encode(eng.last_hashes.2),
            });
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }
        Commands::TraceHashes {
            rule,
            home,
            away,
            seed,
            ticks,
            require_finished,
            out_htr,
            out_spec,
            out_commands,
            out_checkpoints,
            checkpoint_every,
        } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let spec = bundle
                .build_production_match_init_spec(
                    &rule,
                    &home,
                    &away,
                    seed,
                    StateHashMode::PerTickRolling,
                )
                .expect("build spec");
            let spec_bytes = spec.to_canonical_le_bytes();
            let mut sink = VecSimSink::default();
            let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
            let mut cmds = Vec::new();
            let every = checkpoint_every.map(|n| n.max(1));
            let mut anchors = Vec::new();
            let checkpoint =
                |eng: &SimulationEngine, tick: u32, anchors: &mut Vec<serde_json::Value>| {
                    let Some(dir) = &out_checkpoints else { return };
                    let bytes = eng
                        .capture_checkpoint_snapshot()
                        .try_to_canonical_le_bytes()
                        .expect("encode checkpoint");
                    let file = format!("{tick:06}.ckpt");
                    fs::write(dir.join(&file), &bytes).expect("write checkpoint");
                    anchors.push(serde_json::json!({
                        "tick": tick,
                        "next_ingress_seq": eng.state.next_ingress_seq,
                        "file": file,
                        "bytes": bytes.len(),
                        "sha256": hex::encode(sha256_bytes(&bytes)),
                    }));
                };
            if let Some(dir) = &out_checkpoints {
                fs::create_dir_all(dir).expect("create checkpoint directory");
            }
            // Construction already ran Stage 8 for tick 0, so this anchor is the
            // state before tick 1: label it with the engine's actual sim_tick.
            if every.is_some() {
                checkpoint(&eng, eng.state.sim_tick, &mut anchors);
            }
            for _ in 0..ticks {
                let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
                if every.is_some_and(|n| eng.state.sim_tick.is_multiple_of(n)) {
                    checkpoint(&eng, eng.state.sim_tick, &mut anchors);
                }
                if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                    break;
                }
            }
            let end_reason = eng.state.end_reason;
            if matches!(
                end_reason,
                Some(
                    GameEndReason::DeterminismInvariantViolation
                        | GameEndReason::MaxSimTicksExceeded
                )
            ) || (require_finished && end_reason != Some(GameEndReason::Normal))
            {
                eprintln!(
                    "trace-hashes: match did not finish normally (tick={}, end_reason={end_reason:?}, limit={ticks})",
                    eng.state.sim_tick
                );
                std::process::exit(1);
            }
            if let Some(sp) = out_spec {
                fs::write(&sp, &spec_bytes).expect("write spec");
            }
            let cmds_bytes = cmds.to_canonical_le_bytes();
            if let Some(path) = out_commands {
                let entries = cmds
                    .iter()
                    .map(|cmd| hex::encode(cmd.to_canonical_le_bytes()))
                    .collect::<Vec<_>>();
                fs::write(
                    path,
                    serde_json::to_vec(&entries).expect("encode command journal"),
                )
                .expect("write command journal");
            }
            let htr = HashTraceV1 {
                format_version: HTR1_VERSION,
                start_tick: 0,
                tick_count: sink.hashes.len() as u32,
                init_spec_sha256: sha256_bytes(&spec_bytes),
                applied_commands_sha256: sha256_bytes(&cmds_bytes),
                records: sink
                    .hashes
                    .iter()
                    .map(|&(t, sh, eh, rh)| HashTraceRecordV1 {
                        tick: t,
                        state_hash: sh,
                        event_hash: eh,
                        rolling_hash: rh,
                    })
                    .collect(),
            };
            fs::write(&out_htr, htr.to_bytes()).expect("write htr");
            if let Some(dir) = &out_checkpoints {
                let manifest = serde_json::json!({
                    "format": "hoops-trace-anchors-v1",
                    "rule": rule, "home": home, "away": away, "seed": seed,
                    "init_spec_sha256": hex::encode(htr.init_spec_sha256),
                    "tick_count": htr.tick_count,
                    "checkpoint_every": every,
                    "anchors": anchors,
                });
                fs::write(
                    dir.join("anchors.json"),
                    serde_json::to_vec_pretty(&manifest).unwrap(),
                )
                .expect("write anchors manifest");
            }
            println!(
                "{{\"records\":{},\"final_rolling_hash\":\"{}\"}}",
                htr.records.len(),
                hex::encode(eng.last_hashes.2)
            );
        }
        Commands::Lint {
            rule,
            home,
            away,
            seed,
            max_ticks,
            require_finished,
        } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let spec = bundle
                .build_production_match_init_spec(
                    &rule,
                    &home,
                    &away,
                    seed,
                    StateHashMode::Disabled,
                )
                .expect("build spec");
            let mut rep = lint_match(&spec, max_ticks).expect("lint");
            if require_finished && rep.end_reason != Some(GameEndReason::Normal) {
                rep.passed = false;
                eprintln!(
                    "lint: match did not finish normally (end_reason={:?})",
                    rep.end_reason
                );
            }
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if !rep.passed {
                std::process::exit(1);
            }
        }
        Commands::Audit {
            rule,
            home,
            away,
            games,
            exp_id,
            seed,
            variant_home_pace,
        } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let spec_a = bundle
                .build_production_match_init_spec(
                    &rule,
                    &home,
                    &away,
                    seed,
                    StateHashMode::Disabled,
                )
                .expect("build spec");
            let mut spec_b = spec_a.clone();
            let baseline_pace = spec_a.home_team.tactics.pace;
            spec_b.home_team.tactics.pace = variant_home_pace.unwrap_or_else(|| {
                if baseline_pace <= 94 {
                    baseline_pace + 6
                } else {
                    baseline_pace - 6
                }
            });
            let ab = run_paired_ab(&spec_a, &spec_b, games, exp_id, MAX_SIM_TICKS as usize);
            let realism = evaluate_realism_batch(&spec_a, games, seed, MAX_SIM_TICKS as usize);
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "baseline_home_pace": baseline_pace,
                    "variant_home_pace": spec_b.home_team.tactics.pace,
                    "ab": ab,
                    "realism": realism,
                }))
                .unwrap()
            );
        }
        Commands::Calibrate {
            rule,
            home,
            away,
            games,
            exp_id,
            seed,
            dataset,
            strict,
        } => {
            let Some(ds) = CalibrationDataset::from_name(&dataset) else {
                eprintln!(
                    "unknown --dataset '{dataset}'; expected one of: custom, dev, regression, validation, holdout"
                );
                std::process::exit(2);
            };
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let rep = if ds == CalibrationDataset::Custom {
                let spec = bundle
                    .build_production_match_init_spec(
                        &rule,
                        &home,
                        &away,
                        seed,
                        StateHashMode::Disabled,
                    )
                    .expect("build spec");
                run_calibration_check(&spec, exp_id, games, MAX_SIM_TICKS as usize)
            } else {
                let presets = dataset_presets(ds);
                let total_games = games.max(presets.len());
                let specs: Vec<MatchInitSpecV2> = (0..total_games)
                    .map(|i| {
                        let preset = presets[i % presets.len()];
                        let round = (i / presets.len()) as u64;
                        let game_seed = (preset.base_seed ^ exp_id).wrapping_add(round);
                        bundle
                            .build_production_match_init_spec(
                                &rule,
                                preset.home_team_id,
                                preset.away_team_id,
                                game_seed,
                                StateHashMode::Disabled,
                            )
                            .expect("build preset spec")
                    })
                    .collect();
                run_calibration_suite(ds, &specs, exp_id, MAX_SIM_TICKS as usize)
            };
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            let completion_failed =
                rep.eval_games == 0 || rep.realism.completed_games != rep.eval_games;
            if completion_failed || (strict && !rep.within_targets) {
                std::process::exit(1);
            }
        }
        Commands::Diagnose {
            rule,
            home,
            away,
            seed,
            from_tick,
            to_tick,
            player,
            json,
        } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let spec = bundle
                .build_production_match_init_spec(
                    &rule,
                    &home,
                    &away,
                    seed,
                    StateHashMode::PerTickRolling,
                )
                .expect("build spec");
            let mut sink = VecSimSink::default();
            let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
            eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
                from_tick,
                to_tick,
                player_roster_idx: player,
                max_candidates: 5,
            });
            let mut cmds = Vec::new();
            while eng.state.sim_tick <= to_tick {
                let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
                if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                    break;
                }
            }
            let records = eng.diagnostic_records();
            if json {
                let out = serde_json::json!({
                    "rule": rule,
                    "home": home,
                    "away": away,
                    "seed": seed,
                    "from_tick": from_tick,
                    "to_tick": to_tick,
                    "player_filter": player,
                    "final_rolling_hash": hex::encode(eng.last_hashes.2),
                    "record_count": records.len(),
                    "records": records,
                });
                println!("{}", serde_json::to_string_pretty(&out).unwrap());
            } else {
                println!(
                    "=== Hoops 5-Stage Decision Diagnostic ({home} vs {away}, seed={seed}, ticks={from_tick}..={to_tick}, records={}) ===",
                    records.len()
                );
                for rec in records {
                    let top_str = if rec.opportunity.top_candidates.is_empty() {
                        "none".to_owned()
                    } else {
                        rec.opportunity
                            .top_candidates
                            .iter()
                            .map(|c| format!("{}={:.3}", c.action, c.score))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    println!(
                        "tick={:04} poss={:03} Q{} sc={:?} {} (r={}, side={})
  [1 Perception ] pos=({:.2},{:.2}) ball=({:.2},{:.2}) spd={:.2}m/s yaw={:.2} rim={:.2}m def1={:.2}m(r={}) def2={:.2}m pre_catch_scan={} dt={}ms rel_def={}cm clear={} def_over={} pnr={} ang={:.2} roll={}cm help_pull={} adv_open={}cm extra_win={} team_prof={} clutch_hier={}
  [2 Opportunity] mode={} legal={} top=[{}]
  [3 Decision   ] window={} src={} chosen={:?} feet={} cadence={} next={}
  [4 Intent     ] play={}:p{}({}) state={} timer={} hold={} follow={} iso={} fake={} reason={} interrupt={:?}
  [5 Execution  ] applied={:?} veto={:?}",
                        rec.tick,
                        rec.possession_id,
                        rec.perception.quarter,
                        rec.perception.shot_clock_ds,
                        rec.player_name,
                        rec.player_roster_idx,
                        rec.team_side,
                        rec.perception.player_pos_m[0],
                        rec.perception.player_pos_m[1],
                        rec.perception.ball_pos_m[0],
                        rec.perception.ball_pos_m[1],
                        rec.perception.handler_speed_m_s,
                        rec.perception.handler_yaw_rad,
                        rec.perception.dist_to_rim_m,
                        rec.perception.nearest_def_dist_m,
                        rec.perception.nearest_def_roster_idx,
                        rec.perception.second_def_dist_m,
                        rec.perception.pre_catch_scanned,
                        rec.perception.drive_delta_t_ms,
                        rec.perception.contest_at_release_cm,
                        rec.perception.shot_window_clear,
                        rec.perception.defender_closeout_overshoot,
                        rec.perception.observed_pnr_coverage,
                        rec.perception.pnr_screen_angle_quality,
                        rec.perception.pnr_roller_advantage_cm,
                        rec.perception.help_pull_count,
                        rec.perception.advantage_pass_target_open_cm,
                        rec.perception.extra_pass_window,
                        rec.perception.team_identity_profile,
                        rec.perception.clutch_hierarchy_active,
                        rec.opportunity.mode,
                        rec.opportunity.legal_count,
                        top_str,
                        rec.decision.window_state,
                        rec.decision.source,
                        rec.decision.chosen_action,
                        rec.decision.feet_set_ticks,
                        rec.decision.cadence_ticks,
                        rec.decision.next_eval_tick,
                        rec.intent.active_play_id,
                        rec.intent.play_phase_idx,
                        rec.intent.play_status,
                        rec.intent.action_state,
                        rec.intent.action_timer_ds,
                        rec.intent.hold_active,
                        rec.intent.follow_play_active,
                        rec.intent.switch_iso_active,
                        rec.intent.pump_fake_active,
                        rec.intent.transition_reason,
                        rec.intent.intent_interrupt_reason,
                        rec.execution.applied_action,
                        rec.execution.veto_reason,
                    );
                }
            }
        }
        Commands::Bench { rule, ticks } => {
            let bundle = ConfigBundle::load_from_dir(&cli.configs_dir).expect("load configs");
            let spec = bundle
                .build_production_match_init_spec(
                    &rule,
                    "boston_five_out",
                    "mile_high_hub",
                    1,
                    StateHashMode::Disabled,
                )
                .expect("build spec");
            let t0 = Instant::now();
            let mut sink = NullSimSink;
            let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
            let mut cmds = Vec::new();
            let mut done = 0usize;
            for _ in 0..ticks {
                let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
                done += 1;
                if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                    break;
                }
            }
            let elapsed = t0.elapsed().as_secs_f64();
            let tps = (done as f64) / elapsed.max(1.0e-6);
            println!("{{\"ticks\":{done},\"elapsed_s\":{elapsed:.4},\"ticks_per_sec\":{tps:.1}}}");
        }
    }
}
