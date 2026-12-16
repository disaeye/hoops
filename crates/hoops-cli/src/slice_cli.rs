use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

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
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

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
}

#[derive(Args)]
pub(super) struct VerifyArgs {
    #[arg(long)]
    input: PathBuf,
    #[arg(long)]
    policy: Option<PathBuf>,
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
    compare_slice(
        &a,
        args.possession,
        args.policy.as_deref(),
        &args.left,
        &args.right,
    )
    .map(|value| (value, 0))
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
        match compare_slice(archive, index, profile, left, right) {
            Ok(value) => slices.push(value),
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
fn compare_slice(
    archive: &SliceArchive,
    index: usize,
    profile: Option<&Path>,
    left: &[SlicePolicyOverride],
    right: &[SlicePolicyOverride],
) -> Result<Value> {
    let start = archive
        .boundaries
        .get(index)
        .ok_or("slice index out of range")?;
    let run = |label, overrides| {
        replay_segment(archive, index, start, profile, overrides)
            .map_err(|e| format!("{label} slice {index}, comparison unavailable: {e}"))
    };
    let left = run("left", left)?;
    let right = run("right", right)?;
    let first_difference = left
        .outputs
        .hashes
        .iter()
        .zip(&right.outputs.hashes)
        .find(|(l, r)| l != r)
        .map(|(l, _)| l.0)
        .or_else(|| {
            left.outputs
                .hashes
                .get(right.outputs.hashes.len())
                .or_else(|| right.outputs.hashes.get(left.outputs.hashes.len()))
                .map(|h| h.0)
        });
    Ok(
        json!({ "slice": index, "seed": archive.init_spec.seed, "start_checkpoint_sha256": hex::encode(start.checkpoint.boundary_hash()),
        "same_output": slice_output_sha256(&left) == slice_output_sha256(&right),
        "first_hash_difference_tick": first_difference, "left": summary(&left), "right": summary(&right) }),
    )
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
