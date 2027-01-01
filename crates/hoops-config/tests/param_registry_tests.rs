use std::path::PathBuf;

use hoops_config::{
    extract_tunables_entries, validate_tunables_with_registry, ConfigBundle, ParamClass,
    ParamRegistryFile, ParamStatus, MAX_ACTIVE_CLASS_D_CAP,
};
use hoops_core::{EngineTunables, PhysicsTunables};

fn workspace_configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs")
}

fn load_real_tunables_and_registry() -> (EngineTunables, ParamRegistryFile) {
    let dir = workspace_configs_dir();
    let tunables_str = std::fs::read_to_string(dir.join("tunables/default_v1.toml"))
        .expect("read default_v1.toml");
    let mut tunables: EngineTunables =
        toml::from_str(&tunables_str).expect("parse default_v1.toml");
    tunables.upgrade_wire_version();

    let registry_str = std::fs::read_to_string(dir.join("tunables/param_registry.toml"))
        .expect("read param_registry.toml");
    let registry: ParamRegistryFile =
        toml::from_str(&registry_str).expect("parse param_registry.toml");
    (tunables, registry)
}

#[test]
fn real_configs_tunables_and_registry_pass_full_validation() {
    let (tunables, registry) = load_real_tunables_and_registry();

    assert_eq!(registry.param.len(), EngineTunables::FIELD_COUNT);
    assert_eq!(extract_tunables_entries(&tunables).len(), 117);

    validate_tunables_with_registry(&tunables, &registry)
        .expect("real default_v1.toml must pass registry validation");

    // EngineTunables::default() must also satisfy all bounds and dead-param freeze checks.
    validate_tunables_with_registry(&EngineTunables::default(), &registry)
        .expect("EngineTunables::default() must pass registry validation");

    // Verify class/status distribution matches the verified audit counts.
    let active_d = registry
        .param
        .iter()
        .filter(|e| e.class == ParamClass::D && e.status != ParamStatus::DeprecatedDead)
        .count();
    let dead = registry
        .param
        .iter()
        .filter(|e| e.status == ParamStatus::DeprecatedDead)
        .count();
    assert_eq!(active_d, 12);
    assert!(active_d <= MAX_ACTIVE_CLASS_D_CAP);
    assert_eq!(dead, 46);

    // Full ConfigBundle load exercises the integrated loader hook.
    let bundle = ConfigBundle::load_from_dir(&workspace_configs_dir())
        .expect("ConfigBundle::load_from_dir must succeed with param_registry.toml");
    assert_eq!(
        bundle.tunables.tunables_schema_version,
        EngineTunables::WIRE_V2
    );
    // Freeze gate: default_v1.toml physics values must strictly equal frozen world_physics SSOT.
    assert_eq!(
        bundle.tunables.physics,
        PhysicsTunables::frozen(),
        "default_v1.toml physics fields drifted from frozen world_physics SSOT"
    );
}

#[test]
fn missing_registry_entry_is_rejected() {
    let (tunables, mut registry) = load_real_tunables_and_registry();
    let removed = registry.param.pop().expect("non-empty registry");

    let err = validate_tunables_with_registry(&tunables, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing") && err.contains(&removed.key),
        "expected missing key error for {}, got: {err}",
        removed.key
    );
}

#[test]
fn duplicate_and_unknown_registry_entries_are_rejected() {
    let (tunables, mut registry) = load_real_tunables_and_registry();
    let dup = registry.param[0].clone();
    registry.param.push(dup);

    let err = validate_tunables_with_registry(&tunables, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("duplicate"),
        "expected duplicate key error, got: {err}"
    );

    let (_, mut registry2) = load_real_tunables_and_registry();
    registry2.param[0].key = "nonexistent_tunable_key".to_owned();
    let err2 = validate_tunables_with_registry(&tunables, &registry2)
        .unwrap_err()
        .to_string();
    assert!(
        err2.contains("unknown tunable key"),
        "expected unknown key error, got: {err2}"
    );
}

#[test]
fn out_of_bounds_and_non_finite_values_are_rejected() {
    let (mut tunables, registry) = load_real_tunables_and_registry();
    tunables.resolution.shot_alpha_contest = 99.0;
    let err = validate_tunables_with_registry(&tunables, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("outside registered bounds") && err.contains("shot_alpha_contest"),
        "expected out-of-bounds error, got: {err}"
    );

    let (mut tunables_nan, registry) = load_real_tunables_and_registry();
    tunables_nan.resolution.rebound_sigma_m = f64::NAN;
    let err_nan = validate_tunables_with_registry(&tunables_nan, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err_nan.contains("non-finite") && err_nan.contains("rebound_sigma_m"),
        "expected NaN error, got: {err_nan}"
    );

    let (mut tunables_inf, registry) = load_real_tunables_and_registry();
    tunables_inf.resolution.shot_zone_bias_3[1] = f64::INFINITY;
    let err_inf = validate_tunables_with_registry(&tunables_inf, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err_inf.contains("non-finite") && err_inf.contains("shot_zone_bias_3[1]"),
        "expected Inf array element error, got: {err_inf}"
    );
}

#[test]
fn modifying_deprecated_dead_parameter_is_rejected() {
    // 1. Dead parameter frozen at EngineTunables::default()
    let (mut tunables, registry) = load_real_tunables_and_registry();
    tunables.decision.transition_push_scale = 1.25;
    let err = validate_tunables_with_registry(&tunables, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("deprecated_dead") && err.contains("transition_push_scale"),
        "expected dead-parameter freeze error, got: {err}"
    );

    // 2. Dead parameter pinned at its historical default_v1.toml value
    let (mut tunables2, registry) = load_real_tunables_and_registry();
    tunables2.decision.pace_tempo_scale = 1.50;
    let err2 = validate_tunables_with_registry(&tunables2, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err2.contains("deprecated_dead") && err2.contains("pace_tempo_scale"),
        "expected dead-parameter freeze error for pinned key, got: {err2}"
    );
}

#[test]
fn exceeding_active_class_d_cap_is_rejected() {
    let (tunables, mut registry) = load_real_tunables_and_registry();
    // Promote one active Class B parameter to Class D active_sunset -> 13 active Class D (> 12)
    let entry = registry
        .param
        .iter_mut()
        .find(|e| e.key == "shot_alpha_zone")
        .expect("find shot_alpha_zone");
    entry.class = ParamClass::D;
    entry.status = ParamStatus::ActiveSunset;
    entry.tunable_in_g3 = false;

    let err = validate_tunables_with_registry(&tunables, &registry)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("active Class D parameter count 13 exceeds cap 12"),
        "expected active Class D cap error, got: {err}"
    );

    // Attempting to raise max_active_class_d above the hardcoded baseline cap (12) is also rejected.
    let (tunables2, mut registry2) = load_real_tunables_and_registry();
    registry2.max_active_class_d = MAX_ACTIVE_CLASS_D_CAP + 1;
    let err2 = validate_tunables_with_registry(&tunables2, &registry2)
        .unwrap_err()
        .to_string();
    assert!(
        err2.contains("exceeds baseline cap"),
        "expected baseline cap error, got: {err2}"
    );
}
