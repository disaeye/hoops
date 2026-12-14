//! Architecture boundary (`DEC-074`): the domain layer (`PIM`) must not depend
//! on the frozen wire protocol directory (`PSM`), nor may domain state depend
//! back on engine execution modules or offense read private defense plans.
//!
//! The guard walks every `.rs` file under `src/` at test time, so a newly added
//! module is covered automatically. Only the files listed in [`PSM_BOUNDARY_FILES`]
//! (and the `wire_schema_v1/` tree itself, plus `cfg(test)` `*_probe.rs` modules)
//! are exempt.

use std::fs;
use std::path::{Path, PathBuf};

/// Files that legitimately sit on the PIM → PSM seam: the codec trait itself (with
/// its primitive impls), the ABI entry point, projections that call the wire
/// encoder, checkpoints that call a wire codec, and the crate root that
/// declares/re-exports the PSM module.
const PSM_BOUNDARY_FILES: &[&str] = &[
    "lib.rs",
    "canonical_le_bytes.rs",
    "wasm_abi.rs",
    "model.rs",
    "engine/frames.rs",
    "engine/checkpoint.rs",
    "engine/mod.rs",
    "hash.rs",
];

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn rel(path: &Path) -> String {
    path.strip_prefix(src_dir())
        .expect("path under src/")
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_psm_boundary(rel_path: &str) -> bool {
    rel_path.starts_with("wire_schema_v1/")
        || rel_path.ends_with("_probe.rs")
        || PSM_BOUNDARY_FILES.contains(&rel_path)
}

/// Every non-boundary source file with its contents, in stable path order.
fn guarded_sources() -> Vec<(String, String)> {
    let mut files = Vec::new();
    collect_rust_files(&src_dir(), &mut files);
    files
        .iter()
        .map(|p| rel(p))
        .filter(|r| !is_psm_boundary(r))
        .map(|r| {
            let src = fs::read_to_string(src_dir().join(&r)).unwrap();
            (r, src)
        })
        .collect()
}

fn code_line(line: &str) -> bool {
    !line.trim_start().starts_with("//")
}

#[test]
fn domain_modules_do_not_reference_the_wire_schema() {
    let sources = guarded_sources();
    assert!(
        sources.len() >= 40,
        "expected the guard to cover the whole crate, found {} files",
        sources.len()
    );
    let mut violations = String::new();
    for (name, src) in &sources {
        for (i, line) in src.lines().enumerate() {
            if code_line(line) && line.contains("wire_schema_v1") {
                violations.push_str(&format!("{}:{}: {}", name, i + 1, line));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "domain -> wire_schema_v1 reference(s):\n{violations}"
    );
}

#[test]
fn wire_codecs_stay_out_of_the_domain_modules() {
    let mut violations = String::new();
    for (name, src) in guarded_sources() {
        if src
            .lines()
            .any(|l| l.starts_with("impl") && l.contains("CanonicalLeBytes for"))
        {
            violations.push_str(&format!("{name} implements CanonicalLeBytes\n"));
        }
    }
    assert!(
        violations.is_empty(),
        "canonical byte layout leaked into the domain layer:\n{violations}"
    );
}

#[test]
fn spec_schema_stands_alone_and_core_only_re_exports_it() {
    // `hoops-spec` owns the configuration domain and its codecs. It must not
    // depend back on the engine crate, and the moved `hoops-core` modules may
    // only forward to it (no second copy of the frozen byte layouts).
    let manifest =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoops-spec/Cargo.toml"))
            .unwrap();
    let dependencies: Vec<&str> = manifest
        .lines()
        .filter(|l| l.contains('=') && !l.starts_with("["))
        .filter(|l| {
            !(l.starts_with("name") || l.starts_with("version") || l.starts_with("edition"))
        })
        .collect();
    assert!(
        !dependencies.is_empty() && dependencies.iter().all(|l| l.contains("workspace = true")),
        "hoops-spec must only use workspace dependencies (no path or hoops-* crates): {manifest}"
    );
    for (name, target) in [
        ("canonical_le_bytes.rs", "canonical_le_bytes"),
        ("commands.rs", "commands"),
        ("config_ir.rs", "config_ir"),
        ("enums.rs", "enums"),
        ("tunables.rs", "tunables"),
        ("wire_schema_v1/config_ir.rs", "wire_schema_v1::config_ir"),
    ] {
        let src = fs::read_to_string(src_dir().join(name)).unwrap();
        assert!(
            src.contains(&format!("pub use hoops_spec::{target}::*;")),
            "{name} must only re-export hoops-spec::{target}"
        );
        assert!(
            !src.lines().any(|l| l.starts_with("impl")
                || l.starts_with("pub struct")
                || l.starts_with("pub enum")),
            "{name} must not duplicate schema definitions"
        );
    }
}

#[test]
fn every_psm_boundary_entry_still_exists() {
    // Keep the allowlist honest: a renamed or deleted boundary file must be
    // removed from `PSM_BOUNDARY_FILES` rather than silently widening the guard.
    for entry in PSM_BOUNDARY_FILES {
        assert!(
            src_dir().join(entry).is_file(),
            "PSM_BOUNDARY_FILES lists a missing file: {entry}"
        );
    }
}

#[test]
fn domain_state_does_not_depend_on_engine() {
    let mut violations = String::new();
    for (name, src) in [
        (
            "state.rs",
            fs::read_to_string(src_dir().join("state.rs")).unwrap(),
        ),
        (
            "defense_plan.rs",
            fs::read_to_string(src_dir().join("defense_plan.rs")).unwrap(),
        ),
        (
            "intent_state.rs",
            fs::read_to_string(src_dir().join("intent_state.rs")).unwrap(),
        ),
        (
            "wire_schema_v1/intent_state.rs",
            fs::read_to_string(src_dir().join("wire_schema_v1/intent_state.rs")).unwrap(),
        ),
    ] {
        for (i, line) in src.lines().enumerate() {
            if code_line(line) && line.contains("crate::engine") {
                violations.push_str(&format!("{}:{}: {}", name, i + 1, line));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "domain state -> engine reference(s):\n{violations}"
    );
}

#[test]
fn engine_intent_type_paths_remain_compatible() {
    let _: hoops_core::engine::offense::SwitchIsoState =
        hoops_core::intent_state::SwitchIsoState::default();
    let _: hoops_core::engine::strict_policy::StrictPolicyState =
        hoops_core::intent_state::StrictPolicyState::default();
    let _: Option<hoops_core::engine::HoldCommitment> =
        None::<hoops_core::intent_state::HoldCommitment>;
}

#[test]
fn offense_does_not_read_private_defense_plan_fields() {
    let src = fs::read_to_string(src_dir().join("engine/offense.rs")).unwrap();
    let forbidden = [
        "gameplan_id(",
        "protect_targets",
        "pnr_rule_override",
        "manual_matchup_lock",
        "adaptive_coverage",
    ];
    let mut violations = String::new();
    for (i, line) in src.lines().enumerate() {
        if !code_line(line) {
            continue;
        }
        if forbidden.iter().any(|needle| line.contains(needle)) {
            violations.push_str(&format!("engine/offense.rs:{}: {line}\n", i + 1));
        }
    }
    assert!(
        violations.is_empty(),
        "offense referenced private TeamDefensePlan member(s):\n{violations}"
    );
}

#[test]
fn wire_modules_re_export_the_domain_types_so_legacy_paths_resolve() {
    // Every pre-existing `wire_schema_v1::{state,enums,events,commands,tunables,config_ir}::T`
    // path keeps working through these glob re-exports.
    use hoops_core::wire_schema_v1::{commands, config_ir, enums, events, state, tunables};
    let _: state::GameState;
    let _: enums::CommandSide = enums::CommandSide::Home;
    let _: events::GameRecordEventV1;
    let _: commands::AnchoredCommand;
    let _: tunables::EngineTunables = tunables::EngineTunables::default();
    let _: config_ir::MatchInitSpecV2;
    // …and the crate root exposes domain types directly.
    let _: hoops_core::GameState;
    let _: hoops_core::EngineTunables = hoops_core::EngineTunables::default();
    let _: hoops_core::config_ir::MatchInitSpecV2;
    let _: hoops_core::defense_plan::TeamDefensePlan;
}

#[test]
fn guard1_game_state_and_checkpoint_do_not_implement_public_canonical_le_bytes() {
    // Plan A: GameState and EngineCheckpointSnapshotV2 must only expose fallible
    // validated serialization (`try_write_canonical_le` / `try_to_canonical_le_bytes`),
    // never infallible `impl CanonicalLeBytes`.
    let state_wire = fs::read_to_string(src_dir().join("wire_schema_v1/state.rs")).unwrap();
    for forbidden in [
        "impl CanonicalLeBytes for GameState",
        "impl CanonicalLeBytes for EngineCheckpointSnapshotV2",
    ] {
        assert!(
            !state_wire
                .lines()
                .any(|l| code_line(l) && l.contains(forbidden)),
            "Guard 1 violated: found `{forbidden}` in wire_schema_v1/state.rs"
        );
    }
}

#[test]
fn guard2_shot_lifecycle_and_pending_release_writes_stay_in_allowlist() {
    const WRITE_ALLOWLIST: &[&str] = &[
        "engine/mod.rs",
        "engine/offense.rs",
        "engine/rules_commit.rs",
        "wire_schema_v1/state.rs",
    ];
    let mut files = Vec::new();
    collect_rust_files(&src_dir(), &mut files);
    let mut violations = String::new();
    for path in files {
        let r = rel(&path);
        if r.ends_with("_probe.rs") || WRITE_ALLOWLIST.contains(&r.as_str()) {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap();
        for (i, line) in content.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            let trimmed = line.trim();
            if trimmed.contains(".shot_lifecycle =")
                || trimmed.contains(".shot_lifecycle.")
                    && trimmed.contains(" = ")
                || trimmed.contains(".pending_release =")
            {
                violations.push_str(&format!("{}:{}: {}
", r, i + 1, line));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Guard 2 violated: unauthorized write to shot_lifecycle/pending_release:
{violations}"
    );
}
