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
    let l3_dir = src_dir().join("engine/l3_cognition");
    let mut offense_files = Vec::new();
    for entry in fs::read_dir(&l3_dir).unwrap() {
        let path = entry.unwrap().path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with("offense") && name.ends_with(".rs") {
                offense_files.push(path);
            }
        }
    }
    offense_files.sort();
    assert!(
        !offense_files.is_empty(),
        "expected offense*.rs files under engine/l3_cognition/"
    );
    let forbidden = [
        "gameplan_id(",
        "protect_targets",
        "pnr_rule_override",
        "manual_matchup_lock",
        "adaptive_coverage",
    ];
    let mut violations = String::new();
    for path in offense_files {
        let rel = path.strip_prefix(src_dir()).unwrap().display().to_string();
        let src = fs::read_to_string(&path).unwrap();
        for (i, line) in src.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            if forbidden.iter().any(|needle| line.contains(needle)) {
                violations.push_str(&format!("{rel}:{}: {line}\n", i + 1));
            }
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
        "engine/l3_cognition/offense.rs",
        "engine/l2_rules/contact_adjudication.rs",
        "engine/l2_rules/rules_commit.rs",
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
                || trimmed.contains(".shot_lifecycle.") && trimmed.contains(" = ")
                || trimmed.contains(".pending_release =")
            {
                violations.push_str(&format!(
                    "{}:{}: {}
",
                    r,
                    i + 1,
                    line
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Guard 2 violated: unauthorized write to shot_lifecycle/pending_release:
{violations}"
    );
}

#[test]
fn guard3_hoops_core_is_deterministic_with_no_wall_clock_or_io() {
    let mut files = Vec::new();
    collect_rust_files(&src_dir(), &mut files);
    let mut violations = String::new();
    let forbidden = [
        "std::time::SystemTime",
        "std::time::Instant",
        "rand::thread_rng",
        "std::fs::",
        "std::net::",
    ];
    for path in files {
        let r = rel(&path);
        if r.ends_with("_probe.rs") {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap();
        let prod_content = content.split("#[cfg(test)]").next().unwrap_or(&content);
        for (i, line) in prod_content.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            for pat in forbidden {
                if line.contains(pat) {
                    violations.push_str(&format!("{}:{}: forbidden `{}`\n", r, i + 1, pat));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Guard 3 violated: non-deterministic or I/O API in hoops-core:\n{violations}"
    );
}

#[test]
fn guard4_frozen_wire_layout_and_counts() {
    assert_eq!(hoops_core::EngineTunables::WIRE_V2, 2);
    assert_eq!(hoops_core::EngineTunables::FIELD_COUNT, 117);
    assert_eq!(hoops_core::EngineTunables::SCALAR_COUNT, 173);
    assert_eq!(hoops_core::PUBLIC_FRAME_BYTES, 124);
    assert_eq!(hoops_core::DEBUG_FRAME_BYTES, 118);
    assert_eq!(hoops_core::SELF_COACH_SIDECAR_BYTES, 45);
    assert_eq!(hoops_core::RuleCode::COUNT, 38);
    assert_eq!(hoops_core::CommandRejectReason::COUNT, 28);
    assert_eq!(hoops_core::CommandAbortReason::COUNT, 11);
}

#[test]
fn guard5_no_legacy_decision_compat_symbols() {
    let mut files = Vec::new();
    collect_rust_files(&src_dir(), &mut files);
    let mut violations = String::new();
    let forbidden = [
        "LegacyCompatView",
        "Binding::Legacy",
        ".is_legacy(",
        "fn is_legacy(",
        "legacy_projection",
        "LEGACY_POLICY_ID",
    ];
    for path in files {
        let r = rel(&path);
        let content = fs::read_to_string(&path).unwrap();
        for (i, line) in content.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            for pat in forbidden {
                if line.contains(pat) {
                    violations.push_str(&format!("{}:{}: forbidden `{}`\n", r, i + 1, pat));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Guard 5 violated: legacy decision compatibility symbol reintroduced:\n{violations}"
    );
}

#[test]
fn guard6_model_observation_strips_internal_heuristic_scores() {
    let input = hoops_core::DecisionInput {
        kind: hoops_core::DecisionKind::PlayCall,
        instruction: "Pick play".to_string(),
        observation: hoops_core::CourtObservation {
            tick: 1,
            quarter: 1,
            game_clock_ds: 7200,
            shot_clock_ds: Some(240),
            home_score: 0,
            away_score: 0,
            side: hoops_core::decision::TeamSide::Home,
            actor_roster_idx: None,
            attack_direction: 1.0,
            ball_xyz_m: [0.0, 0.0, 1.0],
            active_play_id: None,
            players: Vec::new(),
            context: std::collections::BTreeMap::new(),
        },
        legal_actions: vec![hoops_core::LegalAction {
            id: "a".to_string(),
            label: "A".to_string(),
            description: "Option A".to_string(),
            code_score: Some(0.95),
        }],
    };
    let sanitized = input.sanitized_for_model();
    assert!(
        sanitized
            .legal_actions
            .iter()
            .all(|a| a.code_score.is_none()),
        "Guard 6 violated: sanitized_for_model() leaked internal code_score"
    );
}

#[test]
fn guard7_decision_kind_exhaustive_roundtrip_and_router_isolation() {
    use hoops_core::decision::TeamSide;
    use hoops_core::{CodeDecisionProvider, DecisionKind, DecisionRouter};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    let mut names = BTreeSet::new();
    for kind in DecisionKind::ALL {
        let name = kind.as_str();
        assert!(!name.is_empty(), "DecisionKind::as_str must be non-empty");
        assert!(
            names.insert(name),
            "duplicate DecisionKind::as_str value: {name}"
        );
        assert_eq!(
            DecisionKind::from_name(name),
            Some(kind),
            "DecisionKind::from_name failed to round-trip {name}"
        );

        let mut router = DecisionRouter::default();
        let custom = Arc::new(CodeDecisionProvider::new(
            format!("custom_{name}"),
            0.0,
            true,
        ));
        router.set_scoped_provider(TeamSide::Home, kind, custom);
        assert!(router.has_custom_provider(TeamSide::Home, kind));
        if kind != DecisionKind::RefereeCall {
            assert!(!router.has_custom_provider(TeamSide::Away, kind));
        }
        assert_eq!(
            router.provider_for(TeamSide::Home, kind).id(),
            format!("custom_{name}")
        );
        for other in DecisionKind::ALL {
            if other != kind {
                assert!(
                    !router.has_custom_provider(TeamSide::Home, other),
                    "scoped provider for {name} leaked into {}",
                    other.as_str()
                );
            }
        }
    }
}

#[test]
fn guard8_four_layer_engine_boundaries() {
    // 1. All 4 architectural layer directories must physically exist under engine/
    for layer_dir in [
        "engine/l4_coach",
        "engine/l3_cognition",
        "engine/l2_rules",
        "engine/l1_physics",
    ] {
        assert!(
            src_dir().join(layer_dir).is_dir(),
            "Guard 8 violated: missing required layer directory src/{layer_dir}"
        );
    }

    // 2. Canonical unified decision module is src/decision.rs (no legacy unified_decision.rs split)
    assert!(
        src_dir().join("decision.rs").is_file(),
        "Guard 8 violated: missing canonical src/decision.rs"
    );
    assert!(
        !src_dir().join("unified_decision.rs").exists(),
        "Guard 8 violated: legacy src/unified_decision.rs must not exist"
    );

    // 3. L1 Physics MUST NEVER reference L3/L4 decision providers or routers
    let mut l1_files = Vec::new();
    collect_rust_files(&src_dir().join("engine/l1_physics"), &mut l1_files);
    assert!(
        !l1_files.is_empty(),
        "Guard 8: engine/l1_physics has no .rs files"
    );
    let l1_forbidden = [
        "DecisionProvider",
        "DecisionRouter",
        "DecisionKind",
        "invoke_decision",
    ];
    let mut l1_violations = String::new();
    for path in l1_files {
        let r = rel(&path);
        let content = fs::read_to_string(&path).unwrap();
        for (i, line) in content.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            if l1_forbidden.iter().any(|needle| line.contains(needle)) {
                l1_violations.push_str(&format!(
                    "{}:{}: {}
",
                    r,
                    i + 1,
                    line
                ));
            }
        }
    }
    assert!(
        l1_violations.is_empty(),
        "Guard 8 violated: L1 physics layer referenced L3/L4 decision abstractions:
{l1_violations}"
    );

    // 4. L2 Rules MUST NEVER reference L3 player intent cognition modules
    let mut l2_files = Vec::new();
    collect_rust_files(&src_dir().join("engine/l2_rules"), &mut l2_files);
    assert!(
        !l2_files.is_empty(),
        "Guard 8: engine/l2_rules has no .rs files"
    );
    let l2_forbidden = [
        "OffBallIntent",
        "DefensiveIntent",
        "step_offball_decisions",
        "step_defense_decisions",
    ];
    let mut l2_violations = String::new();
    for path in l2_files {
        let r = rel(&path);
        let content = fs::read_to_string(&path).unwrap();
        for (i, line) in content.lines().enumerate() {
            if !code_line(line) {
                continue;
            }
            if l2_forbidden.iter().any(|needle| line.contains(needle)) {
                l2_violations.push_str(&format!(
                    "{}:{}: {}
",
                    r,
                    i + 1,
                    line
                ));
            }
        }
    }
    assert!(
        l2_violations.is_empty(),
        "Guard 8 violated: L2 rules layer referenced L3 player intent cognition:
{l2_violations}"
    );

    // 5. Every internal execution hook carries an explicit ExecutionLayer classification
    for &pt in hoops_core::execution_hooks::DecisionPointId::ALL {
        let _layer: hoops_core::execution_hooks::ExecutionLayer = pt.layer();
    }

    // 6. Core extracted layer files exist and zero stale `unified_decision` tokens remain in src/
    for core_file in [
        "engine/l4_coach/coach_decisions.rs",
        "engine/l2_rules/contact_adjudication.rs",
        "engine/l1_physics/kinematics.rs",
    ] {
        assert!(
            src_dir().join(core_file).is_file(),
            "Guard 8 violated: missing extracted core layer file src/{core_file}"
        );
    }
    let mut all_src = Vec::new();
    collect_rust_files(&src_dir(), &mut all_src);
    let mut stale_hits = String::new();
    for path in all_src {
        let r = rel(&path);
        let content = fs::read_to_string(&path).unwrap();
        for (i, line) in content.lines().enumerate() {
            if line.contains("unified_decision") {
                stale_hits.push_str(&format!(
                    "{}:{}: {}
",
                    r,
                    i + 1,
                    line
                ));
            }
        }
    }
    assert!(
        stale_hits.is_empty(),
        "Guard 8 violated: stale `unified_decision` reference(s) remain in src/:
{stale_hits}"
    );
}
