//! Basketball Lab `lab-run` CLI 子命令：加载 `LabScenarioSpec` JSON，运行 1v1/2v2/3v3/5v5 沙箱并导出 `.hframes.zst`。

use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use hoops_config::ConfigBundle;
use hoops_core::events::GameRecordEventPayload;
use hoops_core::lab::LabScenarioSpec;
use hoops_core::{step_with_batch_ai, SimulationEngine, StateHashMode, StepStatus, VecSimSink};
use hoops_output::{
    encode_soa_zstd_archive_with_coach_sidecars, Hps1Header, LiveBoxScoreState, StreamVisibility,
};

#[derive(Args)]
pub struct LabRunArgs {
    /// Path to LabScenarioSpec JSON file (e.g. configs/lab/cases/1v1_iso_top.json)
    pub case_path: PathBuf,
    /// Optional output directory for frames.hframes.zst, header.hps1, boxscore.json, summary.json
    #[arg(long)]
    pub out_dir: Option<PathBuf>,
    /// Override scenario duration_ticks
    #[arg(long)]
    pub ticks: Option<u32>,
    /// Override scenario seed
    #[arg(long)]
    pub seed: Option<u64>,
}

fn hex_32(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn run(args: LabRunArgs, configs_dir: &Path) -> Result<serde_json::Value, String> {
    let raw = fs::read_to_string(&args.case_path)
        .map_err(|e| format!("failed to read {}: {e}", args.case_path.display()))?;
    let mut lab: LabScenarioSpec = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid LabScenarioSpec {}: {e}", args.case_path.display()))?;
    if let Some(ticks) = args.ticks {
        lab.duration_ticks = ticks;
    }
    if let Some(seed) = args.seed {
        lab.seed = seed;
    }
    lab.validate()?;

    let bundle = ConfigBundle::load_from_dir(configs_dir)
        .map_err(|e| format!("failed to load configs from {}: {e}", configs_dir.display()))?;
    let spec = bundle
        .build_production_match_init_spec(
            &lab.rule,
            &lab.home_team,
            &lab.away_team,
            lab.seed,
            StateHashMode::PerTickRolling,
        )
        .map_err(|e| format!("failed to build MatchInitSpecV2: {e}"))?;

    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::from_lab_scenario(&spec, &lab, &mut sink)?;
    let mut cmds = Vec::new();
    let mut ticks_executed = 0u32;
    for _ in 0..lab.duration_ticks {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        ticks_executed += 1;
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    let mut fga = 0u32;
    let mut fgm = 0u32;
    let mut passes = 0u32;
    let mut turnovers = 0u32;
    let mut fouls = 0u32;
    for ev in &sink.events {
        match ev.payload {
            GameRecordEventPayload::ShotResolved { points_awarded, .. } => {
                fga += 1;
                if points_awarded > 0 {
                    fgm += 1;
                }
            }
            GameRecordEventPayload::PassCompleted { .. } => {
                passes += 1;
            }
            GameRecordEventPayload::TurnoverCommitted { .. } => {
                turnovers += 1;
            }
            GameRecordEventPayload::FoulAssessedRecord { .. } => {
                fouls += 1;
            }
            _ => {}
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

    let summary = serde_json::json!({
        "schema": "hoops_lab_run_v1",
        "id": lab.id,
        "description": lab.description,
        "seed": lab.seed,
        "duration_ticks": lab.duration_ticks,
        "ticks_executed": ticks_executed,
        "active_home": eng.active_slot_count(0),
        "active_away": eng.active_slot_count(1),
        "active_mask": lab.active_mask,
        "lock_lineups": lab.lock_lineups,
        "score_home": eng.state.team_states[0].score_on_court,
        "score_away": eng.state.team_states[1].score_on_court,
        "fga": fga,
        "fgm": fgm,
        "passes": passes,
        "turnovers": turnovers,
        "fouls": fouls,
        "frames": sink.public_frames.len(),
        "events": sink.events.len(),
        "final_phase": format!("{:?}", eng.state.game_phase),
        "state_hash": hex_32(&eng.last_hashes.0),
        "rolling_hash": hex_32(&eng.last_hashes.2),
    });

    if let Some(dir) = args.out_dir {
        fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create out_dir {}: {e}", dir.display()))?;
        fs::write(dir.join("header.hps1"), hdr.to_bytes())
            .map_err(|e| format!("failed to write header.hps1: {e}"))?;
        let zstd_arc = encode_soa_zstd_archive_with_coach_sidecars(
            &hdr,
            &sink.public_frames,
            &sink.events,
            &sink.self_coach_frames,
            3,
        )
        .map_err(|e| format!("failed to encode frames.hframes.zst: {e}"))?;
        fs::write(dir.join("frames.hframes.zst"), zstd_arc)
            .map_err(|e| format!("failed to write frames.hframes.zst: {e}"))?;
        fs::write(
            dir.join("boxscore.json"),
            serde_json::to_string_pretty(&boxs).unwrap(),
        )
        .map_err(|e| format!("failed to write boxscore.json: {e}"))?;
        fs::write(
            dir.join("summary.json"),
            serde_json::to_string_pretty(&summary).unwrap(),
        )
        .map_err(|e| format!("failed to write summary.json: {e}"))?;
    }

    Ok(summary)
}

pub fn report(res: Result<serde_json::Value, String>) {
    match res {
        Ok(val) => println!("{}", serde_json::to_string_pretty(&val).unwrap()),
        Err(err) => {
            eprintln!("lab-run error: {err}");
            std::process::exit(2);
        }
    }
}
