//! Architecture boundary (`DEC-074`): the domain layer (`PIM`) must not depend
//! on the frozen wire protocol directory (`PSM`).
//!
//! `GameState`, the enums, events, commands and tunables live in crate-root
//! domain modules; `wire_schema_v1` owns the canonical codecs and archive
//! records and imports the domain types. The reverse edge — domain code
//! importing `wire_schema_v1`, or a `CanonicalLeBytes` impl leaking back into
//! a domain module — is what let the storage format constrain the business
//! model. These tests fail as soon as that edge reappears.

const DOMAIN_SOURCES: &[(&str, &str)] = &[
    ("state", include_str!("../src/state.rs")),
    ("enums", include_str!("../src/enums.rs")),
    ("events", include_str!("../src/events.rs")),
    ("commands", include_str!("../src/commands.rs")),
    ("tunables", include_str!("../src/tunables.rs")),
    ("intent_state", include_str!("../src/intent_state.rs")),
];

#[test]
fn domain_modules_do_not_import_the_wire_schema() {
    let mut violations = String::new();
    for (name, src) in DOMAIN_SOURCES {
        for (i, line) in src.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("use ") && t.contains("wire_schema_v1") {
                violations.push_str(&format!("{name}.rs:{}: {line}\n", i + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "domain -> wire_schema_v1 import(s):\n{violations}"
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
fn wire_modules_re_export_the_domain_types_so_legacy_paths_resolve() {
    // Every pre-existing `wire_schema_v1::{state,enums,events,commands,tunables}::T`
    // path keeps working through these glob re-exports.
    use hoops_core::wire_schema_v1::{commands, enums, events, state, tunables};
    let _: state::GameState;
    let _: enums::CommandSide = enums::CommandSide::Home;
    let _: events::GameRecordEventV1;
    let _: commands::AnchoredCommand;
    let _: tunables::EngineTunables = tunables::EngineTunables::default();
    // …and the crate root still exposes them directly.
    let _: hoops_core::GameState;
    let _: hoops_core::EngineTunables = hoops_core::EngineTunables::default();
}
