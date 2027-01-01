use std::path::PathBuf;

use clap::Parser;

pub const MAX_ACTIVE_LIVE_GAMES: usize = 100;
pub const MAX_ACTIVE_BATCH_ENGINES: usize = 8;
pub const MAX_WS_CONNECTIONS: usize = 256;
pub const MAX_TRACKED_WAL_SIM_SLOTS: usize = 256;
/// Finished batch runs (and promoted finished Live matches) kept in memory for the
/// `/boxscore`, `/events` and `/narrative` handlers. Published matches fall back
/// to the archive after eviction or if `batch_pool` declines retention.
pub const MAX_RETAINED_BATCH_RESULTS: usize = 256;

pub const BATCH_POOL_CAP_BYTES: usize = 192 * 1024 * 1024;
pub const BATCH_POOL_HWM_BYTES: usize = 176 * 1024 * 1024;
pub const LIVE_POOL_CAP_BYTES: usize = 64 * 1024 * 1024;
pub const LIVE_POOL_ADMIT_LIMIT_BYTES: usize = 56 * 1024 * 1024;
pub const CONFIG_CACHE_CAP_BYTES: usize = 42 * 1024 * 1024;
pub const PHASE_B_RETAIN_CAP_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_CONFIG_UPLOAD_BYTES: usize = 512 * 1024;

pub const LIVE_PLAYER_CMD_BUF_BYTES: usize = 44 * 1024;
pub const LIVE_SYSTEM_CMD_RESERVE_BYTES: usize = 20 * 1024;
pub const LIVE_EVENT_LOG_BUF_BYTES: usize = 320 * 1024;
pub const LIVE_EVENT_LOG_MAX_COUNT: usize = 8_192;

pub const WS_QUEUE_MAX_MSGS: usize = 4_096;
pub const WS_QUEUE_MAX_BYTES: usize = 4 * 1024 * 1024;
pub const WS_HWM_MSGS: usize = 1_024;
pub const WS_HWM_BYTES: usize = 1024 * 1024;
pub const WS_LWM_MSGS: usize = 256;
pub const WS_LWM_BYTES: usize = 256 * 1024;
pub const WS_STALL_TIMEOUT_MS: u64 = 5_000;
pub const CLOSE_FRAME_WRITE_TIMEOUT_MS: u64 = 500;

pub const WAL_GROUP_COMMIT_MAX_WAIT_MS: u64 = 2;
pub const WAL_GROUP_COMMIT_MAX_RECORDS: usize = 128;
pub const WAL_COMMIT_TIMEOUT_MS: u64 = 2_000;
pub const FINALIZE_FLUSH_TIMEOUT_MS: u64 = 60_000;
pub const PHASE_A_MAX_ROUNDS: usize = 4;
pub const PHASE_A_MAX_WALL_MS: u64 = 15_000;
pub const PHASE_B_MAX_WALL_MS: u64 = 10_000;

pub const DEFAULT_DEV_JWT_SECRET: &str = "hoops-dev-hs256-secret";

/// Disk retention defaults for published match archives (prevents unbounded
/// volume growth across Railway redeploys).
pub const DEFAULT_MAX_RETAINED_ARCHIVES: usize = 30;
pub const DEFAULT_ARCHIVE_MAX_AGE_HOURS: u64 = 72;
pub const DEFAULT_ARCHIVE_MAX_TOTAL_MB: u64 = 256;
pub const ARCHIVE_PRUNE_INTERVAL_SECS: u64 = 15 * 60;
pub const ARCHIVE_ORPHAN_GRACE_SECS: u64 = 60 * 60;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "hoops-server",
    about = "Hoops concurrent HTTP/WS simulation microservice"
)]
pub struct ServerConfig {
    /// HTTP + WebSocket listen address (default 127.0.0.1:31110)
    #[arg(long, default_value = "127.0.0.1:31110")]
    pub bind: String,

    /// Directory containing TOML rules, teams, playbooks, defenses, tunables, and badges
    #[arg(long, default_value = "configs")]
    pub configs_dir: PathBuf,

    /// Directory containing static Web UI assets served at /
    #[arg(long, default_value = "viewer")]
    pub viewer_dir: PathBuf,

    /// Shared durable WAL + archive data directory
    #[arg(long, default_value = "data/hoops-server")]
    pub data_dir: PathBuf,

    /// HS256 JWT verification secret
    #[arg(long, default_value = DEFAULT_DEV_JWT_SECRET)]
    pub jwt_secret: String,

    /// Allow the unauthenticated demo-token endpoint and permissive CORS on non-loopback binds
    #[arg(long, default_value_t = false)]
    pub allow_demo_auth: bool,

    /// On Unix, enable SIGHUP to validate and reload configs for future matches (loopback only)
    #[arg(long, default_value_t = false)]
    pub dev_reload: bool,

    /// Maximum number of finished/aborted match archives kept on disk (0 disables count cap)
    #[arg(long, default_value_t = DEFAULT_MAX_RETAINED_ARCHIVES)]
    pub max_retained_archives: usize,

    /// Maximum age in hours for finished/aborted match archives on disk (0 disables age cap)
    #[arg(long, default_value_t = DEFAULT_ARCHIVE_MAX_AGE_HOURS)]
    pub archive_max_age_hours: u64,

    /// Maximum total disk size in MiB across archived matches (0 disables size cap)
    #[arg(long, default_value_t = DEFAULT_ARCHIVE_MAX_TOTAL_MB)]
    pub archive_max_total_mb: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:31110".to_owned(),
            configs_dir: PathBuf::from("configs"),
            viewer_dir: PathBuf::from("viewer"),
            data_dir: PathBuf::from("data/hoops-server"),
            jwt_secret: DEFAULT_DEV_JWT_SECRET.to_owned(),
            allow_demo_auth: false,
            dev_reload: false,
            max_retained_archives: DEFAULT_MAX_RETAINED_ARCHIVES,
            archive_max_age_hours: DEFAULT_ARCHIVE_MAX_AGE_HOURS,
            archive_max_total_mb: DEFAULT_ARCHIVE_MAX_TOTAL_MB,
        }
    }
}

impl ServerConfig {
    pub fn is_loopback_bind(&self) -> bool {
        if let Ok(addr) = self.bind.parse::<std::net::SocketAddr>() {
            return addr.ip().is_loopback();
        }
        self.bind
            .split_once(':')
            .is_some_and(|(host, _)| host.eq_ignore_ascii_case("localhost"))
    }

    pub fn demo_auth_enabled(&self) -> bool {
        self.is_loopback_bind() || self.allow_demo_auth
    }

    /// Apply Railway/container environment variable overrides for archive retention
    /// without requiring extra CLI flags in Dockerfile CMD.
    pub fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("HOOPS_MAX_RETAINED_ARCHIVES") {
            if let Ok(parsed) = v.trim().parse::<usize>() {
                self.max_retained_archives = parsed;
            }
        }
        if let Ok(v) = std::env::var("HOOPS_ARCHIVE_MAX_AGE_HOURS") {
            if let Ok(parsed) = v.trim().parse::<u64>() {
                self.archive_max_age_hours = parsed;
            }
        }
        if let Ok(v) = std::env::var("HOOPS_ARCHIVE_MAX_TOTAL_MB") {
            if let Ok(parsed) = v.trim().parse::<u64>() {
                self.archive_max_total_mb = parsed;
            }
        }
    }
}
