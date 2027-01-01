use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Args;
use hoops_config::{ConfigBundle, PolicyProfile};
use hoops_core::execution_hooks::{DecisionPointId, MatchPolicies, PolicyRegistry, TeamSide};
use hoops_core::journal::PossessionJournal;
use hoops_core::slice::{
    run_period_transition, run_slice, ReplayBoundary, ReplaySegment, SliceBoundary,
    SlicePolicyOverride, SliceRunInput, SliceRunOutput, SliceStopReason,
};
use hoops_core::*;
use hoops_output::slice_archive::{
    slice_output_sha256, ArchivedSlice, SliceArchive, SliceFileKind,
};
use hoops_output::{encode_soa_zstd_archive_with_coach_sidecars, Hps1Header, StreamVisibility};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const BLIND_PACK_SCHEMA: &str = "hoops_blind_pack_v1";

#[derive(Args)]
pub(super) struct ExportArgs {
    /// Existing .hpsx to extract from; otherwise record a new batch match.
    #[arg(long, requires = "possession", conflicts_with_all = ["policy", "forfeit_at"])]
    input: Option<PathBuf>,
    /// Zero-based physical slice index (includes opening and period transitions).
    #[arg(long, requires = "input")]
    possession: Option<usize>,
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value = "nba")]
    rule: String,
    #[arg(long, default_value = "boston_five_out")]
    home: String,
    #[arg(long, default_value = "mile_high_hub")]
    away: String,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Optional TOML for the initial bindings and registered policies.
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Schedule a home forfeit for a short, deterministically finished fixture.
    #[arg(long)]
    forfeit_at: Option<u32>,
}

#[derive(Args)]
pub(super) struct ReplayArgs {
    #[arg(long)]
    input: PathBuf,
    #[arg(long, default_value_t = 0)]
    possession: usize,
    /// TOML providing the archive's registered implementations and any override.
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Temporary team fallback in the form home:OnBallAction:script_id (repeatable).
    #[arg(long = "override", value_parser = parse_override)]
    overrides: Vec<SlicePolicyOverride>,
}

#[derive(Args)]
pub(super) struct DiffArgs {
    #[arg(long)]
    input: PathBuf,
    #[arg(long, default_value_t = 0)]
    possession: usize,
    /// Compare every physical slice of the archive from one load. A slice whose
    /// counterfactual cannot be compared is reported in place; the exit status is 3
    /// when any slice was unavailable and 2 when the archive itself cannot be read.
    #[arg(long, conflicts_with = "possession")]
    all_slices: bool,
    #[arg(long)]
    policy: Option<PathBuf>,
    #[arg(long = "left", value_parser = parse_override)]
    left: Vec<SlicePolicyOverride>,
    #[arg(long = "right", required = true, value_parser = parse_override)]
    right: Vec<SlicePolicyOverride>,
    /// Export a hoops_blind_pack_v1 directory reusing the replayed left/right frame streams.
    #[arg(long, conflicts_with = "all_slices")]
    export_blind_pack: Option<PathBuf>,
    /// Reveal label recorded for the left track when exporting a blind pack.
    #[arg(long, default_value = "left")]
    left_label: String,
    /// Reveal label recorded for the right track when exporting a blind pack.
    #[arg(long, default_value = "right")]
    right_label: String,
}

#[derive(Args)]
pub(super) struct BlindPackArgs {
    #[arg(long, default_value = "nba")]
    rule: String,
    #[arg(long, default_value = "boston_five_out")]
    home: String,
    #[arg(long, default_value = "mile_high_hub")]
    away: String,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "baseline")]
    baseline_label: String,
    #[arg(long, default_value = "candidate")]
    candidate_label: String,
    /// Optional policy profile TOML for the baseline track.
    #[arg(long)]
    baseline_policy: Option<PathBuf>,
    /// Optional policy profile TOML for the candidate track.
    #[arg(long)]
    candidate_policy: Option<PathBuf>,
    /// Optional .hpsx/.hslice archive to generate a slice-based blind pack.
    #[arg(long)]
    slice_input: Option<PathBuf>,
    /// Zero-based physical slice index when --slice-input is used.
    #[arg(long, default_value_t = 0)]
    possession: usize,
    /// Optional temporary team fallback override for baseline in slice mode (repeatable).
    #[arg(long = "baseline-override", value_parser = parse_override)]
    baseline_overrides: Vec<SlicePolicyOverride>,
    /// Optional temporary team fallback override for candidate in slice mode (repeatable).
    #[arg(long = "candidate-override", value_parser = parse_override)]
    candidate_overrides: Vec<SlicePolicyOverride>,
    /// Optional inclusive start tick of the exported replay window.
    #[arg(long)]
    from_tick: Option<u32>,
    /// Optional inclusive end tick of the exported replay window.
    #[arg(long)]
    to_tick: Option<u32>,
    /// Optional deterministic blinding seed override.
    #[arg(long)]
    blind_seed: Option<u64>,
    /// Output directory for manifest.json, slot_0.hframes.zst and slot_1.hframes.zst.
    #[arg(long)]
    out_dir: PathBuf,
}

#[derive(Args)]
pub(super) struct VerifyArgs {
    #[arg(long)]
    input: PathBuf,
    #[arg(long)]
    policy: Option<PathBuf>,
}

struct BlindPackTrack<'a> {
    frames: &'a [PublicFrameV1],
    events: &'a [GameRecordEventV1],
    sidecars: &'a [(u8, SelfCoachFrameSidecar)],
    reveal_label: String,
    policy_override: Option<String>,
    output_sha256: String,
}

fn parse_override(s: &str) -> std::result::Result<SlicePolicyOverride, String> {
    let mut parts = s.split(':');
    let side = match parts.next() {
        Some("home") => TeamSide::Home,
        Some("away") => TeamSide::Away,
        _ => return Err("expected home or away".into()),
    };
    let point = parts
        .next()
        .and_then(DecisionPointId::from_name)
        .ok_or("unknown decision point")?;
    let policy_id = parts
        .next()
        .filter(|id| !id.is_empty())
        .ok_or("missing policy ID")?;
    if parts.next().is_some() {
        return Err("expected side:DecisionPoint:policy_id".into());
    }
    Ok(SlicePolicyOverride {
        side,
        point,
        policy_id: policy_id.into(),
    })
}

fn format_override(ov: &SlicePolicyOverride) -> String {
    let side = match ov.side {
        TeamSide::Home => "home",
        TeamSide::Away => "away",
    };
    format!("{side}:{:?}:{}", ov.point, ov.policy_id)
}

fn format_policy_override(
    profile: Option<&Path>,
    overrides: &[SlicePolicyOverride],
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(path) = profile {
        parts.push(path.display().to_string());
    }
    if !overrides.is_empty() {
        let joined = overrides
            .iter()
            .map(format_override)
            .collect::<Vec<_>>()
            .join(",");
        parts.push(joined);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" | "))
    }
}

fn current_git_rev() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn infer_rule_name(spec: &MatchInitSpecV2) -> &'static str {
    if spec.ruleset.court.length_m < 28.5 {
        "fiba"
    } else {
        "nba"
    }
}

type TickHashRow = (u32, [u8; 32], [u8; 32], [u8; 32]);

fn first_hash_difference(left: &[TickHashRow], right: &[TickHashRow]) -> Option<u32> {
    left.iter()
        .zip(right)
        .find(|(l, r)| l != r)
        .map(|(l, _)| l.0)
        .or_else(|| {
            left.get(right.len())
                .or_else(|| right.get(left.len()))
                .map(|h| h.0)
        })
}

fn encode_blind_track_archive(
    header: &Hps1Header,
    track: &BlindPackTrack<'_>,
    from_tick: Option<u32>,
    to_tick: Option<u32>,
) -> Result<(Vec<u8>, u32, u32)> {
    let frames: Vec<PublicFrameV1> = track
        .frames
        .iter()
        .filter(|f| {
            from_tick.is_none_or(|start| f.tick >= start) && to_tick.is_none_or(|end| f.tick <= end)
        })
        .cloned()
        .collect();
    if frames.is_empty() {
        return Err(format!(
            "track '{}' has no frames in tick window [{:?}, {:?}]",
            track.reveal_label, from_tick, to_tick
        )
        .into());
    }
    let min_tick = frames[0].tick;
    let max_tick = frames[frames.len() - 1].tick;
    // Standalone HSAD archives require contiguous event_seq starting at 1.
    let events: Vec<GameRecordEventV1> = track
        .events
        .iter()
        .filter(|e| e.tick >= min_tick && e.tick <= max_tick)
        .enumerate()
        .map(|(idx, e)| {
            let mut cloned = e.clone();
            cloned.event_seq = (idx + 1) as u64;
            cloned
        })
        .collect();
    let sidecars: Vec<(u8, SelfCoachFrameSidecar)> = track
        .sidecars
        .iter()
        .filter(|(_, sc)| sc.tick >= min_tick && sc.tick <= max_tick)
        .cloned()
        .collect();
    let bytes =
        encode_soa_zstd_archive_with_coach_sidecars(header, &frames, &events, &sidecars, 3)?;
    Ok((bytes, min_tick, max_tick))
}

#[allow(clippy::too_many_arguments)]
fn write_blind_pack(
    out_dir: &Path,
    match_meta: Value,
    first_hash_difference_tick: Option<u32>,
    from_tick: Option<u32>,
    to_tick: Option<u32>,
    header: &Hps1Header,
    baseline: BlindPackTrack<'_>,
    candidate: BlindPackTrack<'_>,
    blind_seed: Option<u64>,
) -> Result<Value> {
    if let (Some(start), Some(end)) = (from_tick, to_tick) {
        if start > end {
            return Err(format!("--from-tick ({start}) cannot exceed --to-tick ({end})").into());
        }
    }

    let (base_bytes, base_min, base_max) =
        encode_blind_track_archive(header, &baseline, from_tick, to_tick)?;
    let (cand_bytes, cand_min, cand_max) =
        encode_blind_track_archive(header, &candidate, from_tick, to_tick)?;

    let mut hash_input = Vec::new();
    hash_input.extend_from_slice(&blind_seed.unwrap_or(0x484f_4f50_5342_5031).to_le_bytes());
    hash_input.extend_from_slice(baseline.output_sha256.as_bytes());
    hash_input.extend_from_slice(candidate.output_sha256.as_bytes());
    hash_input.extend_from_slice(baseline.reveal_label.as_bytes());
    hash_input.extend_from_slice(candidate.reveal_label.as_bytes());
    let pack_digest = sha256_bytes(&hash_input);
    let pack_id = hex::encode(&pack_digest[..8]);
    let swap = (pack_digest[8] & 1) == 1;

    let min_tick = base_min.min(cand_min);
    let max_tick = base_max.max(cand_max);
    let (win_start, win_end) = if from_tick.is_some() || to_tick.is_some() {
        (from_tick.unwrap_or(min_tick), to_tick.unwrap_or(max_tick))
    } else if let Some(diff) = first_hash_difference_tick {
        (
            diff.saturating_sub(30).max(min_tick),
            diff.saturating_add(150).min(max_tick),
        )
    } else {
        (min_tick, max_tick)
    };

    let git_rev = current_git_rev();
    fs::create_dir_all(out_dir)?;

    let ordered = if swap {
        [(candidate, cand_bytes), (baseline, base_bytes)]
    } else {
        [(baseline, base_bytes), (candidate, cand_bytes)]
    };

    let mut entries = Vec::with_capacity(2);
    for (slot_idx, (track, bytes)) in ordered.into_iter().enumerate() {
        let slot_id = format!("slot_{slot_idx}");
        let file = format!("{slot_id}.hframes.zst");
        fs::write(out_dir.join(&file), &bytes)?;
        entries.push(json!({
            "slot_id": slot_id,
            "file": file,
            "reveal_label": track.reveal_label,
            "git_rev": git_rev,
            "policy_override": track.policy_override,
            "output_sha256": track.output_sha256,
        }));
    }

    let manifest = json!({
        "schema": BLIND_PACK_SCHEMA,
        "pack_id": pack_id,
        "match": match_meta,
        "default_window": {
            "start_tick": win_start,
            "end_tick": win_end,
        },
        "first_hash_difference_tick": first_hash_difference_tick,
        "entries": entries,
    });
    let manifest_path = out_dir.join("manifest.json");
    fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;

    Ok(json!({
        "schema": BLIND_PACK_SCHEMA,
        "pack_id": pack_id,
        "out_dir": out_dir,
        "manifest": manifest_path,
        "default_window": {
            "start_tick": win_start,
            "end_tick": win_end,
        },
        "first_hash_difference_tick": first_hash_difference_tick,
        "slot_files": ["slot_0.hframes.zst", "slot_1.hframes.zst"],
    }))
}

fn policies(spec: &MatchInitSpecV2, profile: Option<&Path>) -> Result<MatchPolicies> {
    Ok(match profile {
        Some(path) => PolicyProfile::load(path)?.compile(spec, PolicyRegistry::default())?,
        None => MatchPolicies::default(),
    })
}

fn load(path: &Path) -> Result<SliceArchive> {
    // Check before reading to avoid an unbounded per-file allocation in the CLI.
    use std::io::Read;
    const LIMIT: u64 = (128 << 20) + 52;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("slice archive exceeds the compressed size limit".into());
    }
    Ok(SliceArchive::from_bytes(&bytes)?)
}

pub(super) fn report(result: Result<Value>) {
    match result {
        Ok(value) => println!("{value}"),
        Err(error) => {
            eprintln!("slice command: {error}");
            std::process::exit(2);
        }
    }
}

/// A finished `slice-diff` keeps its full report on stdout even when some slices
/// could not be compared; only that partial outcome uses a distinct exit status.
pub(super) fn report_diff(result: Result<(Value, usize)>) {
    match result {
        Ok((value, unavailable)) => {
            println!("{value}");
            if unavailable > 0 {
                std::process::exit(3);
            }
        }
        Err(error) => report(Err(error)),
    }
}

pub(super) fn blind_pack(args: BlindPackArgs, configs: &Path) -> Result<Value> {
    if let Some(slice_input) = args.slice_input {
        let archive = load(&slice_input)?;
        let index = args.possession;
        let start = archive
            .boundaries
            .get(index)
            .ok_or("slice index out of range")?;
        let base_profile = args.baseline_policy.as_deref();
        let cand_profile = args.candidate_policy.as_deref().or(base_profile);
        let baseline = replay_segment(
            &archive,
            index,
            start,
            base_profile,
            &args.baseline_overrides,
        )
        .map_err(|e| format!("baseline slice {index}: {e}"))?;
        let candidate = replay_segment(
            &archive,
            index,
            start,
            cand_profile,
            &args.candidate_overrides,
        )
        .map_err(|e| format!("candidate slice {index}: {e}"))?;

        let first_diff = first_hash_difference(&baseline.outputs.hashes, &candidate.outputs.hashes);
        let header = Hps1Header::from_init_spec(&archive.init_spec, StreamVisibility::PublicOnly);
        let match_meta = json!({
            "rule": infer_rule_name(&archive.init_spec),
            "home": archive.init_spec.home_team.team_id,
            "away": archive.init_spec.away_team.team_id,
            "seed": archive.init_spec.seed,
            "possession": index,
        });
        return write_blind_pack(
            &args.out_dir,
            match_meta,
            first_diff,
            args.from_tick,
            args.to_tick,
            &header,
            BlindPackTrack {
                frames: &baseline.outputs.public_frames,
                events: &baseline.outputs.events,
                sidecars: &baseline.outputs.self_coach_frames,
                reveal_label: args.baseline_label,
                policy_override: format_policy_override(base_profile, &args.baseline_overrides),
                output_sha256: hex::encode(slice_output_sha256(&baseline)),
            },
            BlindPackTrack {
                frames: &candidate.outputs.public_frames,
                events: &candidate.outputs.events,
                sidecars: &candidate.outputs.self_coach_frames,
                reveal_label: args.candidate_label,
                policy_override: format_policy_override(cand_profile, &args.candidate_overrides),
                output_sha256: hex::encode(slice_output_sha256(&candidate)),
            },
            args.blind_seed,
        );
    }

    let bundle = ConfigBundle::load_from_dir(configs)?;
    let spec = bundle.build_production_match_init_spec(
        &args.rule,
        &args.home,
        &args.away,
        args.seed,
        StateHashMode::PerTickRolling,
    )?;

    let run_full = |profile: Option<&Path>| -> Result<(VecSimSink, [u8; 32])> {
        let mut sink = VecSimSink::default();
        let match_policies = policies(&spec, profile)?;
        let mut eng = SimulationEngine::new_with_policies(&spec, &mut sink, match_policies)?;
        let mut cmds = Vec::new();
        let tick_limit = args
            .to_tick
            .map(|t| (t as usize).saturating_add(1))
            .unwrap_or(50_000);
        for _ in 0..tick_limit {
            if args.to_tick.is_some_and(|t| eng.state.sim_tick > t) {
                break;
            }
            let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
        }
        Ok((sink, eng.last_hashes.2))
    };

    let (base_sink, base_hash) = run_full(args.baseline_policy.as_deref())?;
    let (cand_sink, cand_hash) = run_full(args.candidate_policy.as_deref())?;
    let first_diff = first_hash_difference(&base_sink.hashes, &cand_sink.hashes);
    let header = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let match_meta = json!({
        "rule": args.rule,
        "home": args.home,
        "away": args.away,
        "seed": args.seed,
        "possession": Value::Null,
    });

    write_blind_pack(
        &args.out_dir,
        match_meta,
        first_diff,
        args.from_tick,
        args.to_tick,
        &header,
        BlindPackTrack {
            frames: &base_sink.public_frames,
            events: &base_sink.events,
            sidecars: &base_sink.self_coach_frames,
            reveal_label: args.baseline_label,
            policy_override: format_policy_override(args.baseline_policy.as_deref(), &[]),
            output_sha256: hex::encode(base_hash),
        },
        BlindPackTrack {
            frames: &cand_sink.public_frames,
            events: &cand_sink.events,
            sidecars: &cand_sink.self_coach_frames,
            reveal_label: args.candidate_label,
            policy_override: format_policy_override(args.candidate_policy.as_deref(), &[]),
            output_sha256: hex::encode(cand_hash),
        },
        args.blind_seed,
    )
}

pub(super) fn export(args: ExportArgs, configs: &Path) -> Result<Value> {
    let archive = if let Some(input) = args.input {
        load(&input)?.standalone(args.possession.ok_or("missing slice index")?)?
    } else {
        let spec = ConfigBundle::load_from_dir(configs)?.build_production_match_init_spec(
            &args.rule,
            &args.home,
            &args.away,
            args.seed,
            StateHashMode::PerTickRolling,
        )?;
        let (mut engine, initial) = initialize(&spec, args.policy.as_deref())?;
        let mut pending = None;
        if let Some(tick) = args.forfeit_at {
            pending = engine
                .accept_slice_command(
                    IngressCommand {
                        client_request_id: 1,
                        apply_at_tick: Some(tick),
                        phase: CommandPhase::PreTick,
                        side: CommandSide::Home,
                        payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
                    },
                    &mut NullSimSink,
                )?
                .1;
        }
        let mut archive = SliceArchive {
            kind: SliceFileKind::Match,
            init_spec: spec,
            boundaries: vec![initial],
            slices: Vec::new(),
        };
        loop {
            let (output, inputs) = continuous(
                &mut engine,
                archive.boundaries.last().unwrap(),
                Drive::Record(pending.take()),
            )?;
            let terminal = matches!(output.stop_reason, SliceStopReason::GameOver { .. });
            if matches!(
                output.stop_reason,
                SliceStopReason::GameOver {
                    reason: GameEndReason::DeterminismInvariantViolation
                        | GameEndReason::MaxSimTicksExceeded
                }
            ) {
                return Err(format!(
                    "batch match ended at tick {} with {:?}",
                    output.last_completed_tick, output.stop_reason
                )
                .into());
            }
            archive
                .slices
                .push(ArchivedSlice::from_run(&inputs, &output)?);
            archive.boundaries.push(output.next_boundary);
            if terminal {
                break;
            }
        }
        archive
    };
    let bytes = archive.to_bytes()?;
    fs::write(&args.out, &bytes)?;
    Ok(json!({ "path": args.out, "slices": archive.slices.len(), "bytes": bytes.len() }))
}

fn initialize(
    spec: &MatchInitSpecV2,
    profile: Option<&Path>,
) -> Result<(SimulationEngine, SliceBoundary)> {
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new_with_policies(spec, &mut sink, policies(spec, profile)?)?;
    let anchor =
        ReplayBoundary::opening(&engine.state).map_err(|e| format!("opening boundary: {e:?}"))?;
    let mut journal = PossessionJournal::default();
    journal.observe_tick(0, &engine.state, &sink.events)?;
    let checkpoint = engine.capture_slice_checkpoint(anchor)?;
    Ok((
        engine,
        SliceBoundary {
            checkpoint,
            journal,
        },
    ))
}

// Keep a single live engine for the continuous reference, capturing only at
// cuts. The chained and isolated comparators below restore on every cut.
enum Drive<'a> {
    Record(Option<AcceptedSliceInput>),
    Replay(&'a [AcceptedSliceInput]),
}

fn continuous(
    engine: &mut SimulationEngine,
    start: &SliceBoundary,
    drive: Drive<'_>,
) -> Result<(SliceRunOutput, Vec<AcceptedSliceInput>)> {
    let mut anchor = start.checkpoint.boundary();
    let mut journal = start.journal.clone();
    let mut entries = Vec::new();
    let mut sink = VecSimSink::default();
    let mut recorded = Vec::new();
    let mut cursor = match drive {
        Drive::Record(first) => {
            if let Some(record) = first {
                if let SliceInput::Command(anchored) = record.input {
                    sink.anchored_commands.push(anchored);
                }
                recorded.push(record);
            }
            None
        }
        Drive::Replay(records) => Some(SliceIngress::new(
            records,
            anchor.position(),
            start.checkpoint.next_ingress_seq(),
            start.checkpoint.next_policy_sequence(),
        )?),
    };
    let start_tick = engine.state.sim_tick;
    loop {
        let tick = engine.state.sim_tick;
        let event_start = sink.events.len();
        let mut status = if let Some(c) = &mut cursor {
            c.apply_at_cursor(engine, &mut sink)?;
            engine.step(&mut sink)
        } else {
            let mut accepted = Vec::new();
            let status = step_with_batch_ai(engine, &mut sink, &mut accepted);
            recorded.extend(accepted.into_iter().map(|cmd| AcceptedSliceInput {
                accepted_at_tick: cmd.enqueued_at_tick,
                accepted_phase: CommandPhase::PostWhistle,
                input: SliceInput::Command(cmd),
            }));
            status
        };
        while let StepStatus::AwaitingPostWhistle { ruling_id, .. } = status {
            let cursor = cursor
                .as_mut()
                .ok_or("batch did not resolve its own whistle")?;
            if cursor.apply_at_cursor(engine, &mut sink)? == 0 {
                return Err(format!(
                    "missing PostWhistle input at tick {tick}, ruling {ruling_id}"
                )
                .into());
            }
            status = engine.step(&mut sink);
        }
        let (next, stop) = anchor
            .observe_step(status, &engine.state)
            .map_err(|e| format!("boundary at tick {tick}: {e:?}"))?
            .ok_or("expected a completed tick")?;
        anchor = next;
        entries.extend(journal.observe_tick(tick, &engine.state, &sink.events[event_start..])?);
        if let Some(stop_reason) = stop {
            if let Some(c) = cursor {
                c.finish()?;
            }
            let checkpoint = engine.capture_slice_checkpoint(anchor)?;
            return Ok((
                SliceRunOutput {
                    start_tick,
                    last_completed_tick: tick,
                    stop_reason,
                    consumed_inputs: sink.anchored_commands.len()
                        + recorded
                            .iter()
                            .filter(|r| matches!(r.input, SliceInput::PolicySwitch { .. }))
                            .count(),
                    outputs: sink,
                    journal_entries: entries,
                    next_boundary: SliceBoundary {
                        checkpoint,
                        journal,
                    },
                },
                recorded,
            ));
        }
    }
}

fn replay_segment(
    archive: &SliceArchive,
    index: usize,
    start: &SliceBoundary,
    profile: Option<&Path>,
    overrides: &[SlicePolicyOverride],
) -> Result<SliceRunOutput> {
    let archived = archive
        .slices
        .get(index)
        .ok_or_else(|| format!("slice index {index} out of range"))?;
    let input = SliceRunInput {
        init_spec: &archive.init_spec,
        boundary: start,
        policies: policies(&archive.init_spec, profile)?,
        inputs: &archived.inputs,
        overrides,
    };
    if start.checkpoint.boundary().segment() == ReplaySegment::PeriodTransition {
        Ok(run_period_transition(input)?)
    } else {
        Ok(run_slice(input)?)
    }
}

fn verify_output(
    archive: &SliceArchive,
    index: usize,
    mode: &str,
    output: &SliceRunOutput,
) -> Result<()> {
    let entry = &archive.slices[index];
    let expected_end = &archive.boundaries[index + 1];
    let check = |same, field| {
        if same {
            Ok(())
        } else {
            Err(format!(
                "{mode} slice {index} (ticks {}..={}): {field} mismatch",
                output.start_tick, output.last_completed_tick
            ))
        }
    };
    check(output.stop_reason == entry.stop_reason, "stop reason")?;
    check(
        slice_output_sha256(output) == entry.output_sha256,
        "frame/event/rolling output digest",
    )?;
    check(
        output.journal_entries == entry.journal_entries,
        "journal entries",
    )?;
    check(
        output.next_boundary.journal == expected_end.journal,
        "end journal",
    )?;
    check(
        output.next_boundary.checkpoint.encode()? == expected_end.checkpoint.encode()?,
        "end checkpoint",
    )?;
    Ok(())
}

fn summary(out: &SliceRunOutput) -> Value {
    let score = out
        .outputs
        .public_frames
        .last()
        .map(|f| [f.score_home, f.score_away]);
    json!({ "first_tick": out.start_tick, "last_tick": out.last_completed_tick,
        "stop": out.stop_reason, "score": score, "output_sha256": hex::encode(slice_output_sha256(out)),
        "end_checkpoint_sha256": hex::encode(out.next_boundary.checkpoint.boundary_hash()),
        "consumed_inputs": out.consumed_inputs,
    })
}

pub(super) fn replay(args: ReplayArgs) -> Result<Value> {
    let a = load(&args.input)?;
    let index = args.possession;
    let start = a.boundaries.get(index).ok_or("slice index out of range")?;
    let out = replay_segment(&a, index, start, args.policy.as_deref(), &args.overrides)?;
    if args.overrides.is_empty() {
        verify_output(&a, index, "independent", &out)?;
    }
    Ok(
        json!({"slice": index, "archive_verified": args.overrides.is_empty(), "result": summary(&out)}),
    )
}

/// Returns the comparison and the number of slices that could not be compared.
pub(super) fn diff(args: DiffArgs) -> Result<(Value, usize)> {
    let a = load(&args.input)?;
    if args.all_slices {
        return diff_all(&a, args.policy.as_deref(), &args.left, &args.right);
    }
    let (mut report_val, left_out, right_out, first_diff) = compare_slice_outputs(
        &a,
        args.possession,
        args.policy.as_deref(),
        &args.left,
        &args.right,
    )?;
    if let Some(pack_dir) = args.export_blind_pack {
        let header = Hps1Header::from_init_spec(&a.init_spec, StreamVisibility::PublicOnly);
        let match_meta = json!({
            "rule": infer_rule_name(&a.init_spec),
            "home": a.init_spec.home_team.team_id,
            "away": a.init_spec.away_team.team_id,
            "seed": a.init_spec.seed,
            "possession": args.possession,
        });
        let pack_summary = write_blind_pack(
            &pack_dir,
            match_meta,
            first_diff,
            None,
            None,
            &header,
            BlindPackTrack {
                frames: &left_out.outputs.public_frames,
                events: &left_out.outputs.events,
                sidecars: &left_out.outputs.self_coach_frames,
                reveal_label: args.left_label,
                policy_override: format_policy_override(args.policy.as_deref(), &args.left),
                output_sha256: hex::encode(slice_output_sha256(&left_out)),
            },
            BlindPackTrack {
                frames: &right_out.outputs.public_frames,
                events: &right_out.outputs.events,
                sidecars: &right_out.outputs.self_coach_frames,
                reveal_label: args.right_label,
                policy_override: format_policy_override(args.policy.as_deref(), &args.right),
                output_sha256: hex::encode(slice_output_sha256(&right_out)),
            },
            None,
        )?;
        if let Some(obj) = report_val.as_object_mut() {
            obj.insert("blind_pack".to_owned(), pack_summary);
        }
    }
    Ok((report_val, 0))
}

/// Every physical slice from one loaded archive. A slice whose counterfactual cannot
/// run to its recorded boundary (for example an unrecorded PostWhistle input after an
/// override) is reported in place with the same message a single comparison would
/// exit with, so a scan never hides it and never aborts the remaining slices.
fn diff_all(
    archive: &SliceArchive,
    profile: Option<&Path>,
    left: &[SlicePolicyOverride],
    right: &[SlicePolicyOverride],
) -> Result<(Value, usize)> {
    let mut slices = Vec::with_capacity(archive.slices.len());
    let mut unavailable = 0usize;
    for index in 0..archive.slices.len() {
        match compare_slice_outputs(archive, index, profile, left, right) {
            Ok((value, _, _, _)) => slices.push(value),
            Err(error) => {
                unavailable += 1;
                slices.push(json!({ "slice": index, "unavailable": error.to_string() }));
            }
        }
    }
    Ok((
        json!({ "slices": slices, "compared": archive.slices.len() - unavailable, "unavailable": unavailable }),
        unavailable,
    ))
}

/// One comparison shared by the single-slice and batch entry points, so both report
/// identical fields for the same slice. The left side runs first; if it cannot be
/// replayed, the right side is not run.
fn compare_slice_outputs(
    archive: &SliceArchive,
    index: usize,
    profile: Option<&Path>,
    left: &[SlicePolicyOverride],
    right: &[SlicePolicyOverride],
) -> Result<(Value, SliceRunOutput, SliceRunOutput, Option<u32>)> {
    let start = archive
        .boundaries
        .get(index)
        .ok_or("slice index out of range")?;
    let run = |label, overrides| {
        replay_segment(archive, index, start, profile, overrides)
            .map_err(|e| format!("{label} slice {index}, comparison unavailable: {e}"))
    };
    let left_out = run("left", left)?;
    let right_out = run("right", right)?;
    let first_difference =
        first_hash_difference(&left_out.outputs.hashes, &right_out.outputs.hashes);
    let report = json!({
        "slice": index,
        "seed": archive.init_spec.seed,
        "start_checkpoint_sha256": hex::encode(start.checkpoint.boundary_hash()),
        "same_output": slice_output_sha256(&left_out) == slice_output_sha256(&right_out),
        "first_hash_difference_tick": first_difference,
        "left": summary(&left_out),
        "right": summary(&right_out),
    });
    Ok((report, left_out, right_out, first_difference))
}

pub(super) fn verify(args: VerifyArgs) -> Result<Value> {
    let a = load(&args.input)?;
    let profile = args.policy.as_deref();
    let mut continuous_engine = if a.kind == SliceFileKind::Match {
        let (engine, opening) = initialize(&a.init_spec, profile)?;
        if opening.checkpoint.encode()? != a.boundaries[0].checkpoint.encode()?
            || opening.journal != a.boundaries[0].journal
        {
            return Err(
                "continuous opening boundary mismatch (check the original policy profile)".into(),
            );
        }
        Some(engine)
    } else {
        None
    };
    let mut carried = a.boundaries[0].clone();
    for (index, slice) in a.slices.iter().enumerate() {
        if let Some(engine) = &mut continuous_engine {
            let (out, _) = continuous(engine, &a.boundaries[index], Drive::Replay(&slice.inputs))
                .map_err(|e| format!("continuous slice {index}: {e}"))?;
            verify_output(&a, index, "continuous", &out)?;
        }
        let independent = replay_segment(&a, index, &a.boundaries[index], profile, &[])
            .map_err(|e| format!("independent slice {index}: {e}"))?;
        verify_output(&a, index, "independent", &independent)?;
        if a.kind == SliceFileKind::Match {
            let chained = replay_segment(&a, index, &carried, profile, &[])
                .map_err(|e| format!("chained slice {index}: {e}"))?;
            verify_output(&a, index, "chained", &chained)?;
            carried = chained.next_boundary;
        }
    }
    Ok(
        json!({ "verified": true, "slices": a.slices.len(), "independent": true,
        "chained": a.kind == SliceFileKind::Match, "continuous": a.kind == SliceFileKind::Match }),
    )
}
