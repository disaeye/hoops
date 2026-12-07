//! Architecture boundary (`DEC-074`): the domain layer (`PIM`) must not depend
//! on the frozen wire protocol directory (`PSM`), nor may domain state depend
//! back on engine execution modules or offense read private defense plans.

const DOMAIN_SOURCES: &[(&str, &str)] = &[
    ("state", include_str!("../src/state.rs")),
    ("enums", include_str!("../src/enums.rs")),
    ("events", include_str!("../src/events.rs")),
    ("commands", include_str!("../src/commands.rs")),
    ("tunables", include_str!("../src/tunables.rs")),
    ("intent_state", include_str!("../src/intent_state.rs")),
    ("config_ir", include_str!("../src/config_ir.rs")),
    ("defense_plan", include_str!("../src/defense_plan.rs")),
    ("decision", include_str!("../src/decision.rs")),
    ("perception", include_str!("../src/perception.rs")),
    (
        "perception/continuity",
        include_str!("../src/perception/continuity.rs"),
    ),
    (
        "perception/request",
        include_str!("../src/perception/request.rs"),
    ),
    ("offball", include_str!("../src/offball.rs")),
    ("intent", include_str!("../src/intent.rs")),
    ("screen_intent", include_str!("../src/screen_intent.rs")),
    ("physics/mod", include_str!("../src/physics/mod.rs")),
    ("physics/shot", include_str!("../src/physics/shot.rs")),
    ("tactics/mod", include_str!("../src/tactics/mod.rs")),
    ("rules/mod", include_str!("../src/rules/mod.rs")),
    ("resolve/mod", include_str!("../src/resolve/mod.rs")),
    ("rotation/mod", include_str!("../src/rotation/mod.rs")),
    ("engine/mod", include_str!("../src/engine/mod.rs")),
    ("engine/offense", include_str!("../src/engine/offense.rs")),
    ("engine/defense", include_str!("../src/engine/defense.rs")),
    ("engine/physics", include_str!("../src/engine/physics.rs")),
    ("engine/commands", include_str!("../src/engine/commands.rs")),
    (
        "engine/rules_commit",
        include_str!("../src/engine/rules_commit.rs"),
    ),
    ("engine/rotation", include_str!("../src/engine/rotation.rs")),
    (
        "engine/jump_ball",
        include_str!("../src/engine/jump_ball.rs"),
    ),
    (
        "engine/play_handoff",
        include_str!("../src/engine/play_handoff.rs"),
    ),
    ("engine/screens", include_str!("../src/engine/screens.rs")),
    (
        "engine/strict_policy",
        include_str!("../src/engine/strict_policy.rs"),
    ),
];

#[test]
fn domain_modules_do_not_reference_the_wire_schema() {
    let mut violations = String::new();
    for (name, src) in DOMAIN_SOURCES {
        for (i, line) in src.lines().enumerate() {
            let t = line.trim_start();
            if !t.starts_with("//") && t.contains("wire_schema_v1") {
                violations.push_str(&format!("{name}.rs:{}: {line}\n", i + 1));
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
    for (name, src) in DOMAIN_SOURCES {
        if src
            .lines()
            .any(|l| l.starts_with("impl") && l.contains("CanonicalLeBytes for"))
        {
            violations.push_str(&format!("{name}.rs implements CanonicalLeBytes\n"));
        }
    }
    assert!(
        violations.is_empty(),
        "canonical byte layout leaked into the domain layer:\n{violations}"
    );
}

#[test]
fn domain_state_does_not_depend_on_engine() {
    let mut violations = String::new();
    for (name, src) in [
        ("state", include_str!("../src/state.rs")),
        ("defense_plan", include_str!("../src/defense_plan.rs")),
    ] {
        for (i, line) in src.lines().enumerate() {
            let t = line.trim_start();
            if !t.starts_with("//") && t.contains("crate::engine") {
                violations.push_str(&format!("{name}.rs:{}: {line}\n", i + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "domain state -> engine reference(s):\n{violations}"
    );
}

#[test]
fn offense_does_not_read_private_defense_plan_fields() {
    let src = include_str!("../src/engine/offense.rs");
    let forbidden = [
        "gameplan_id(",
        "protect_targets",
        "pnr_rule_override",
        "manual_matchup_lock",
        "adaptive_coverage",
    ];
    let mut violations = String::new();
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        if forbidden.iter().any(|needle| t.contains(needle)) {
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
