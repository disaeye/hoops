pub mod compiler;
pub mod error;
pub mod functional;
pub mod hasher;
pub mod loader;
pub mod policies;
pub mod registry;
pub mod tactical;

pub use compiler::{
    compile_defense, compile_team, metric_key_from_name, resolve_metric_key, validate_ruleset,
    validate_tunables_with_registry,
};
pub use error::ConfigError;
pub use functional::{derive_functional_profile, natural_tier};
pub use hasher::{compute_config_hashes, ConfigHashInputs};
pub use loader::{
    ensure_production_shot_kinematics, ConfigBundle, RawFunctionalProfileOverride, RawMetricKey,
};
pub use policies::PolicyProfile;
pub use registry::{
    extract_tunables_entries, ParamBounds, ParamClass, ParamRegistryEntry, ParamRegistryFile,
    ParamStatus, ParamValue, MAX_ACTIVE_CLASS_D_CAP,
};
