//! Basketball Lab 1v1 / 2v2 / 3v3 / 5v5 零分叉沙箱场景规范（`LabScenarioSpec`）。
//!
//! 严格复用标准 5v5 `SimulationEngine`（通过 `ROSTER_IDX_NONE` 槽位掩码屏蔽非活跃槽位），
//! 保证 5v5 默认路径零漂移，同时支持受控半场单打、挡拆、突破分球等教学与回归实验。

use crate::enums::CommandSide;
use serde::{Deserialize, Serialize};

fn default_rule() -> String {
    "nba".to_string()
}

fn default_home_team() -> String {
    "boston_five_out".to_string()
}

fn default_away_team() -> String {
    "mile_high_hub".to_string()
}

fn default_seed() -> u64 {
    42
}

fn default_duration_ticks() -> u32 {
    300
}

fn default_lock_lineups() -> bool {
    true
}

/// 沙箱场景中的攻防阵营标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabSide {
    Home,
    Away,
}

impl LabSide {
    #[inline]
    pub fn team_index(self) -> usize {
        match self {
            Self::Home => 0,
            Self::Away => 1,
        }
    }

    #[inline]
    pub fn to_command_side(self) -> CommandSide {
        match self {
            Self::Home => CommandSide::Home,
            Self::Away => CommandSide::Away,
        }
    }
}

/// 沙箱启动时的比赛阶段（默认 `LivePlay`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabPhase {
    #[default]
    #[serde(alias = "live_ball")]
    LivePlay,
    JumpBall,
    InboundSetup,
}

/// 单个活跃槽位球员的初始物理落位与球权配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabPlayerPlacement {
    pub side: LabSide,
    /// 槽位下标（0..5，对应 `active_lineup_slots[slot]`）。
    pub slot: u8,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub vx: f64,
    #[serde(default)]
    pub vy: f64,
    /// 初始朝向（弧度）；省略时进攻方自动朝向己方进攻篮筐，防守方朝向进攻持球点/场地中心。
    #[serde(default)]
    pub yaw: Option<f64>,
    #[serde(default)]
    pub has_ball: bool,
}

/// Basketball Lab 1v1 / 2v2 / 3v3 / 5v5 零分叉沙箱场景定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabScenarioSpec {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_rule")]
    pub rule: String,
    #[serde(default = "default_home_team")]
    pub home_team: String,
    #[serde(default = "default_away_team")]
    pub away_team: String,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_duration_ticks")]
    pub duration_ticks: u32,
    /// 双方 5-bit 活跃槽位掩码 `[home_mask, away_mask]`：
    /// 例如 1v1 = `[0b00001, 0b00001]`，2v2 = `[0b10001, 0b10001]`，
    /// 3v3 = `[0b10101, 0b10101]`，5v5 = `[0b11111, 0b11111]`。
    pub active_mask: [u8; 2],
    /// 设为 `true` 时锁定阵容，跳过死球自动换人。
    #[serde(default = "default_lock_lineups")]
    pub lock_lineups: bool,
    pub possession_side: LabSide,
    #[serde(default)]
    pub shot_clock_ds: Option<u16>,
    #[serde(default)]
    pub game_clock_ds: Option<u16>,
    #[serde(default)]
    pub players: Vec<LabPlayerPlacement>,
    #[serde(default)]
    pub ball_pos: Option<[f64; 3]>,
    #[serde(default)]
    pub ball_vel: Option<[f64; 3]>,
    #[serde(default)]
    pub phase: LabPhase,
}

impl LabScenarioSpec {
    /// 校验场景规范的掩码、槽位范围、有限数值与球权唯一性。
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("lab scenario id must not be empty".to_string());
        }
        for (side_idx, &mask) in self.active_mask.iter().enumerate() {
            if mask & !0x1F != 0 {
                return Err(format!(
                    "active_mask[{side_idx}] = 0x{mask:02x} contains bits outside 0..5"
                ));
            }
            if mask & 0x1F == 0 {
                return Err(format!(
                    "active_mask[{side_idx}] must activate at least one slot"
                ));
            }
        }
        let mut ball_holders = 0usize;
        for (idx, p) in self.players.iter().enumerate() {
            if p.slot >= 5 {
                return Err(format!("players[{idx}].slot {} out of range 0..5", p.slot));
            }
            let team_idx = p.side.team_index();
            if (self.active_mask[team_idx] & (1u8 << p.slot)) == 0 {
                return Err(format!(
                    "players[{idx}] ({:?} slot {}) is not active in active_mask[{team_idx}]=0b{:05b}",
                    p.side, p.slot, self.active_mask[team_idx]
                ));
            }
            if !p.x.is_finite() || !p.y.is_finite() || !p.vx.is_finite() || !p.vy.is_finite() {
                return Err(format!(
                    "players[{idx}] has non-finite position or velocity"
                ));
            }
            if let Some(yaw) = p.yaw {
                if !yaw.is_finite() {
                    return Err(format!("players[{idx}].yaw is non-finite"));
                }
            }
            if p.has_ball {
                ball_holders += 1;
            }
        }
        if ball_holders > 1 {
            return Err(format!(
                "at most one player may have has_ball=true, found {ball_holders}"
            ));
        }
        if let Some(pos) = self.ball_pos {
            if !pos.iter().all(|v| v.is_finite()) {
                return Err("ball_pos contains non-finite values".to_string());
            }
        }
        if let Some(vel) = self.ball_vel {
            if !vel.iter().all(|v| v.is_finite()) {
                return Err("ball_vel contains non-finite values".to_string());
            }
        }
        Ok(())
    }

    /// 返回某方活跃槽位数量（1..=5）。
    #[inline]
    pub fn active_count(&self, side: LabSide) -> u32 {
        (self.active_mask[side.team_index()] & 0x1F).count_ones()
    }
}
