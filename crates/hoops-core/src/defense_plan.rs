//! Domain defense plan runtime state (`PIM`).
//!
//! Fields of [`TeamDefensePlan`] remain private to prevent offense-side code
//! from reading opponent private gameplan settings; only observable matchups,
//! read-only inspection snapshots, and crate-internal defense/wire helpers are
//! exposed. Canonical wire serialization lives in `wire_schema_v1::state`.

use serde::{Deserialize, Serialize};

use crate::commands::{GameplanId, InlinePlayerList, PnrRuleId};
use crate::enums::{PnrCoverageKind, ROSTER_IDX_NONE};
use crate::state::AdaptiveCoverageState;

/// 球队防守计划运行态：按声明顺序进入 `GameState` 的规范字节序列化
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamDefensePlan {
    gameplan_id: GameplanId,
    protect_targets: InlinePlayerList<5>,
    pnr_rule_override: Option<PnrRuleId>,
    manual_matchup_lock: [u8; 2],
    matchups: [u8; 5],
    adaptive_coverage: AdaptiveCoverageState,
}

/// 防守计划只读审计快照，供归因投影器与测试核对
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefensePlanInspection {
    pub gameplan_id: GameplanId,
    pub protect_targets_len: u8,
    pub protect_targets: [u8; 5],
    pub pnr_rule_override: Option<PnrRuleId>,
    pub manual_matchup_lock: [u8; 2],
    pub matchups: [u8; 5],
    pub active_coverage: PnrCoverageKind,
    pub escalated: bool,
}

impl TeamDefensePlan {
    pub fn new(gameplan_id: GameplanId) -> Self {
        Self {
            gameplan_id,
            protect_targets: InlinePlayerList::default(),
            pnr_rule_override: None,
            manual_matchup_lock: [ROSTER_IDX_NONE; 2],
            matchups: [0, 1, 2, 3, 4],
            adaptive_coverage: AdaptiveCoverageState::default(),
        }
    }

    pub(crate) fn from_parts(
        gameplan_id: GameplanId,
        protect_targets: InlinePlayerList<5>,
        pnr_rule_override: Option<PnrRuleId>,
        manual_matchup_lock: [u8; 2],
        matchups: [u8; 5],
        adaptive_coverage: AdaptiveCoverageState,
    ) -> Self {
        Self {
            gameplan_id,
            protect_targets,
            pnr_rule_override,
            manual_matchup_lock,
            matchups,
            adaptive_coverage,
        }
    }

    pub(crate) fn gameplan_id(&self) -> GameplanId {
        self.gameplan_id
    }

    pub(crate) fn set_gameplan_id(&mut self, id: GameplanId) {
        self.gameplan_id = id;
    }

    pub(crate) fn protect_targets(&self) -> InlinePlayerList<5> {
        self.protect_targets
    }

    pub(crate) fn set_protect_targets(&mut self, targets: InlinePlayerList<5>) {
        self.protect_targets = targets;
    }

    pub(crate) fn pnr_rule_override(&self) -> Option<PnrRuleId> {
        self.pnr_rule_override
    }

    pub(crate) fn set_pnr_rule_override(&mut self, value: Option<PnrRuleId>) {
        self.pnr_rule_override = value;
    }

    pub(crate) fn manual_matchup_lock(&self) -> [u8; 2] {
        self.manual_matchup_lock
    }

    pub(crate) fn set_manual_matchup_lock(&mut self, lock: [u8; 2]) {
        self.manual_matchup_lock = lock;
    }

    /// 场上可观测的对位：下标为防守位置，值为被防守的进攻位置
    pub fn matchups(&self) -> [u8; 5] {
        self.matchups
    }

    pub(crate) fn matchups_mut(&mut self) -> &mut [u8; 5] {
        &mut self.matchups
    }

    /// 尝试执行防守换防对位交换：若教练锁定了对位且任一参与防守人为锁定防守人，则拒绝交换。
    pub(crate) fn try_switch_matchup(
        &mut self,
        pos_idx: usize,
        target_off_pos: usize,
        switched_def_mask: u8,
        def_lineup: [u8; 5],
        off_lineup: [u8; 5],
    ) -> Option<(usize, usize)> {
        let [lock_def, lock_off] = self.manual_matchup_lock;
        let lock_active = lock_def != ROSTER_IDX_NONE
            && lock_off != ROSTER_IDX_NONE
            && def_lineup.contains(&lock_def)
            && off_lineup.contains(&lock_off);
        if lock_active && def_lineup[pos_idx] == lock_def {
            return None;
        }
        if usize::from(self.matchups[pos_idx]) == target_off_pos {
            return None;
        }
        let other_def = self
            .matchups
            .iter()
            .position(|&m| usize::from(m) == target_off_pos)?;
        if (switched_def_mask & (1u8 << other_def)) != 0
            || (lock_active && def_lineup[other_def] == lock_def)
        {
            return None;
        }
        self.matchups.swap(pos_idx, other_def);
        Some((other_def, usize::from(self.matchups[other_def])))
    }

    pub(crate) fn set_matchups(&mut self, matchups: [u8; 5]) {
        self.matchups = matchups;
    }

    pub(crate) fn adaptive_coverage(&self) -> AdaptiveCoverageState {
        self.adaptive_coverage
    }

    #[allow(dead_code)]
    pub(crate) fn set_adaptive_coverage(&mut self, adaptive: AdaptiveCoverageState) {
        self.adaptive_coverage = adaptive;
    }

    pub fn inspect(&self) -> DefensePlanInspection {
        let protect_targets = self.protect_targets.as_slice();
        let mut items = [ROSTER_IDX_NONE; 5];
        items[..protect_targets.len()].copy_from_slice(protect_targets);
        DefensePlanInspection {
            gameplan_id: self.gameplan_id,
            protect_targets_len: protect_targets.len() as u8,
            protect_targets: items,
            pnr_rule_override: self.pnr_rule_override,
            manual_matchup_lock: self.manual_matchup_lock,
            matchups: self.matchups,
            active_coverage: self.adaptive_coverage.active_coverage,
            escalated: self.adaptive_coverage.escalated,
        }
    }

    /// 被锁定对位的任一球员下场即解除手动对位锁
    pub(crate) fn release_matchup_lock_for_player(&mut self, out_r: u8) {
        let [locked_defender, locked_attacker] = self.manual_matchup_lock;
        if locked_defender == out_r || locked_attacker == out_r {
            self.manual_matchup_lock = [ROSTER_IDX_NONE; 2];
        }
    }
}
