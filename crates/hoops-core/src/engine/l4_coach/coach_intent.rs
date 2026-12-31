//! L4 教练共享意图（CoachIntent）与纯球队战术配置/回合初始化支持。
//!
//! 严格遵守 Emergence v2 边界：
//! - 教练只向**己方球员**提供共享原则先验（`CoachIntent`），绝不下发逐拍坐标或强阶段倒计时。
//! - 防守方与进攻方各自拥有独立的 `CoachIntent`，互不读取对方配置。

use crate::engine::SimulationEngine;
use crate::tactics::assign_initial_defensive_matchups;
use crate::{commands::*, config_ir::*, enums::*, state::*, tactical_ir::*};

pub use crate::defense_plan::TeamDefensePlan;

/// 本场全部可选防守计划：只按 id 查找，活跃计划的 id 封装在 `TeamDefensePlan` 内。
#[derive(Debug, Clone)]
pub struct DefensePlaybooks(Vec<CompiledDefenseGameplan>);

impl DefensePlaybooks {
    pub fn new(plans: Vec<CompiledDefenseGameplan>) -> Self {
        Self(plans)
    }

    pub(in crate::engine) fn index_of(&self, gameplan_id: &GameplanId) -> Option<usize> {
        self.0
            .iter()
            .position(|plan| plan.gameplan_id == *gameplan_id)
    }

    pub(in crate::engine) fn get(
        &self,
        gameplan_id: &GameplanId,
    ) -> Option<&CompiledDefenseGameplan> {
        self.index_of(gameplan_id).map(|i| &self.0[i])
    }

    pub(in crate::engine) fn get_by_index(&self, idx: usize) -> Option<&CompiledDefenseGameplan> {
        self.0.get(idx)
    }

    #[cfg(test)]
    pub(in crate::engine) fn get_mut(
        &mut self,
        gameplan_id: &GameplanId,
    ) -> Option<&mut CompiledDefenseGameplan> {
        self.index_of(gameplan_id).map(|i| &mut self.0[i])
    }
}

/// 赛前/阵容级 5 人进攻角色枚举（0-alloc, `Copy`）。
///
/// 教练在赛前、换人与回合建立前按己方阵容属性、倾向与徽章分配角色；
/// 场上球员仍通过物理 EPV + 角色倾向偏置自主 Read & React，绝不退回硬编码脚本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum OffensiveRole {
    /// 主控发起点
    PrimaryInitiator = 0,
    /// 二号持球/副攻点
    SecondaryCreator = 1,
    /// 借掩护/外线移动射手
    MovementShooter = 2,
    /// 底角/弱侧定点牵制射手
    #[default]
    CornerSpacer = 3,
    /// 顺下掩护/吃饼内线
    RollBig = 4,
    /// 外弹空间型内线
    PopStretchBig = 5,
    /// 高位肘区发牌/策应轴心
    HighPostHub = 6,
}

impl OffensiveRole {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::PrimaryInitiator,
            1 => Self::SecondaryCreator,
            2 => Self::MovementShooter,
            3 => Self::CornerSpacer,
            4 => Self::RollBig,
            5 => Self::PopStretchBig,
            6 => Self::HighPostHub,
            _ => Self::CornerSpacer,
        }
    }

    #[inline]
    pub fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::PrimaryInitiator),
            1 => Ok(Self::SecondaryCreator),
            2 => Ok(Self::MovementShooter),
            3 => Ok(Self::CornerSpacer),
            4 => Ok(Self::RollBig),
            5 => Ok(Self::PopStretchBig),
            6 => Ok(Self::HighPostHub),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "OffensiveRole",
                value: u32::from(v),
            }),
        }
    }
}

/// 单支球队的本场动作效率账本（0-alloc, `Copy`，纳入 `HSC3` 检查点序列化）。
///
/// 以编译期 `ActionId` 为索引追踪回合使用次数与累计得分、连发计数与暂停后 ATO 标记，
/// 供 L4 教练在回合级贝叶斯选题与防连发衰减中使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionEfficiencyLedger {
    pub attempts: [u16; MAX_ACTIONS],
    pub points: [u16; MAX_ACTIONS],
    pub last_action: u16,
    pub consecutive_same: u8,
    pub last_possession_id: u32,
    pub last_possession_score: u16,
    pub ato_pending: bool,
    pub last_adaptation_possession_id: u32,
    pub press_override: PressOverride,
}

impl Default for ActionEfficiencyLedger {
    fn default() -> Self {
        Self {
            attempts: [0; MAX_ACTIONS],
            points: [0; MAX_ACTIONS],
            last_action: u16::MAX,
            consecutive_same: 0,
            last_possession_id: u32::MAX,
            last_possession_score: 0,
            ato_pending: false,
            last_adaptation_possession_id: u32::MAX,
            press_override: PressOverride::Auto,
        }
    }
}

/// 纯确定性 `splitmix64` 哈希采样器（返回 `[0.0, 1.0)`，不扰动物理/投篮 Philox RNG 流）。
#[inline]
pub(in crate::engine) fn splitmix64_unit(mut x: u64) -> f64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let z = x ^ (x >> 31);
    ((z >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

/// 阵容级/赛前防守角色分配（0-alloc, `Copy`），与 L3 `ShellRole` 正交耦合。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum DefensiveRole {
    /// 领防大闸：主防持球人、挡拆优先 Go-Over 挤过施压
    PoaStopper = 0,
    /// 无球追防锁：死追对手顶射/无球跑动射手，不轻易收缩放空三分
    OffBallChaser = 1,
    /// 换防锋线：体型横移均衡，挡拆优先触发干净换防 Switch
    #[default]
    SwitchWing = 2,
    /// 游弋协防手（Free Safety）：对位弱射手时主动收缩钉子位/油漆区扫荡协防
    Roamer = 3,
    /// 护框中锋：挡拆默认 Drop 沉退、优先承担 LowMan 护框职责
    RimAnchor = 4,
}

impl DefensiveRole {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::PoaStopper),
            1 => Ok(Self::OffBallChaser),
            2 => Ok(Self::SwitchWing),
            3 => Ok(Self::Roamer),
            4 => Ok(Self::RimAnchor),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "DefensiveRole",
                value: v as u32,
            }),
        }
    }
}

/// 正交防守阵型结构（0-alloc, `Copy`），与挡拆覆盖和压迫区域解耦。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum DefensiveShellStructure {
    #[default]
    ManToMan = 0,
    Zone23 = 1,
    Zone32 = 2,
    Zone131 = 3,
}

impl DefensiveShellStructure {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::ManToMan),
            1 => Ok(Self::Zone23),
            2 => Ok(Self::Zone32),
            3 => Ok(Self::Zone131),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "DefensiveShellStructure",
                value: v as u32,
            }),
        }
    }

    #[inline]
    pub const fn is_zone(self) -> bool {
        !matches!(self, Self::ManToMan)
    }
}

/// 正交压迫起始区域（0-alloc, `Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum BallPressureZone {
    #[default]
    HalfCourt = 0,
    ThreeQuarter = 1,
    FullCourtPress = 2,
}

impl BallPressureZone {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::HalfCourt),
            1 => Ok(Self::ThreeQuarter),
            2 => Ok(Self::FullCourtPress),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "BallPressureZone",
                value: v as u32,
            }),
        }
    }
}

/// M65.2: 全场紧逼具体阵型结构（人盯人全场 / 2-2-1 区域紧逼 / 1-2-1-1 钻石紧逼）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PressScheme {
    #[default]
    FullCourtMan = 0,
    Zone221 = 1,
    Diamond1211 = 2,
}

impl PressScheme {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::FullCourtMan),
            1 => Ok(Self::Zone221),
            2 => Ok(Self::Diamond1211),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "PressScheme",
                value: v as u32,
            }),
        }
    }
}

/// M65.2: 教练手动紧逼覆盖优先级（Auto 允许末节自动触发，ForceOff 强制关闭不被末节覆盖）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PressOverride {
    #[default]
    Auto = 0,
    ForceOn = 1,
    ForceOff = 2,
}

impl PressOverride {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::Auto),
            1 => Ok(Self::ForceOn),
            2 => Ok(Self::ForceOff),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "PressOverride",
                value: v as u32,
            }),
        }
    }
}

/// 将历史 `base_scheme`（0=Drop/Base, 1=Switch-All, 2=Blitz-Heavy, 3=Zone）映射为正交 `(防守结构, 默认挡拆覆盖)`。
#[inline]
pub const fn decode_legacy_base_scheme(
    base_scheme: u8,
) -> (DefensiveShellStructure, PnrCoverageKind) {
    match base_scheme {
        1 => (DefensiveShellStructure::ManToMan, PnrCoverageKind::Switch),
        2 => (DefensiveShellStructure::ManToMan, PnrCoverageKind::Blitz),
        3 => (DefensiveShellStructure::Zone23, PnrCoverageKind::Drop),
        _ => (DefensiveShellStructure::ManToMan, PnrCoverageKind::Drop),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoachIntent {
    // --- 进攻共享原则 ---
    /// 本回合编译期战术上下文（空间/动作/读防规则/角色绑定）。
    pub tactical: ActiveTacticalContext,
    /// 赛前/阵容级 5 人进攻角色分配（0-alloc `Copy`）
    pub slot_roles: [OffensiveRole; 5],
    /// 赛前/阵容级 5 人防守角色分配（0-alloc `Copy`，与 L3 ShellRole 正交）
    pub def_roles: [DefensiveRole; 5],
    /// 外线空间拉开倾向 `[0.0, 1.0]`（越高越倾向 4-out / 5-out 拉开三分线）
    pub spacing_bias: f32,
    /// 掩护/挡拆倾向 `[0.0, 1.0]`（越高越鼓励内线主动上前设障、持球人呼唤掩护）
    pub screen_bias: f32,
    /// 进攻节奏/早攻倾向 `[0.0, 1.0]`（越高越倾向转换快攻与提前攻击）
    pub pace_bias: f32,
    /// 核心主攻倾向 `[0.0, 1.0]`（越高越倾向球权集中于核心持球点/关键球终结者）
    pub star_usage_bias: f32,
    /// 冲筐与内线攻击倾向 `[0.0, 1.0]`
    pub paint_attack_bias: f32,
    /// 优先发起点槽位（`0..5`）
    pub preferred_handler_slot: u8,

    // --- 防守共享原则 ---
    /// 护框优先级 `[0.0, 1.0]`（越高越倾向弱侧协防护框）
    pub rim_protect_priority: f32,
    /// 挡拆应对原则：沉退/绕下偏置 `[0.0, 1.0]`
    pub pnr_drop_bias: f32,
    /// 挡拆应对原则：换防偏置 `[0.0, 1.0]`
    pub pnr_switch_bias: f32,
    /// 挡拆应对原则：延误/夹击偏置 `[0.0, 1.0]`
    pub pnr_blitz_bias: f32,
    /// 外线施压强度 `[0.0, 1.0]`（越高越倾向紧逼贴防与挤过掩护）
    pub perimeter_pressure: f32,
    /// 弱侧协防积极度 `[0.0, 1.0]`
    pub help_aggressiveness: f32,
    /// 己方 `DefensePlaybooks` 零分配只读索引（`u16::MAX` 表示无匹配配置）
    pub gameplan_idx: u16,
    /// 正交防守壳层结构（人盯人 / 2-3 联防等）
    pub shell_structure: DefensiveShellStructure,
    /// 正交球权压迫区域（半场 / 四分之三场 / 全场紧逼）
    pub ball_pressure_zone: BallPressureZone,
    /// 换防允许的最大身高差阈值（cm）
    pub switch_max_height_diff_cm: f32,
    /// 是否启用预先换防（Pre-Switch）
    pub pre_switch_enabled: bool,
    /// 预先换防触发半径（m）
    pub pre_switch_trigger_radius_m: f32,
    /// 是否启用低位错位抢换（Scram-Switch）
    pub scram_switch_enabled: bool,
    /// 是否启用底线突破剥离换防（Peel-Switch）
    pub peel_switch_enabled: bool,
    /// M65.2: 基于当前在场阵容身高/护框/外防动态绑定的 5 人联防职责（0/1=上线双卫, 2/3=底线两翼, 4=中路护框轴心）
    pub zone_roles: [u8; 5],
    /// M65.2: 全场紧逼具体阵型结构（FullCourtMan / Zone221 / Diamond1211）
    pub press_scheme: PressScheme,
}

impl Default for CoachIntent {
    fn default() -> Self {
        Self {
            tactical: ActiveTacticalContext::default(),
            slot_roles: [
                OffensiveRole::PrimaryInitiator,
                OffensiveRole::SecondaryCreator,
                OffensiveRole::MovementShooter,
                OffensiveRole::CornerSpacer,
                OffensiveRole::RollBig,
            ],
            def_roles: [
                DefensiveRole::PoaStopper,
                DefensiveRole::OffBallChaser,
                DefensiveRole::SwitchWing,
                DefensiveRole::Roamer,
                DefensiveRole::RimAnchor,
            ],
            spacing_bias: 0.65,
            screen_bias: 0.60,
            pace_bias: 0.55,
            star_usage_bias: 0.50,
            paint_attack_bias: 0.55,
            preferred_handler_slot: 0,
            rim_protect_priority: 0.60,
            pnr_drop_bias: 0.55,
            pnr_switch_bias: 0.25,
            pnr_blitz_bias: 0.20,
            perimeter_pressure: 0.55,
            help_aggressiveness: 0.55,
            gameplan_idx: u16::MAX,
            shell_structure: DefensiveShellStructure::ManToMan,
            ball_pressure_zone: BallPressureZone::HalfCourt,
            switch_max_height_diff_cm: 15.0,
            pre_switch_enabled: false,
            pre_switch_trigger_radius_m: 2.2,
            scram_switch_enabled: false,
            peel_switch_enabled: false,
            zone_roles: [0, 1, 2, 3, 4],
            press_scheme: PressScheme::FullCourtMan,
        }
    }
}

impl SimulationEngine {
    /// 纯只读己方球员徽章检查（0-alloc）。
    fn player_has_badge(&self, snap: &CompiledPlayerSnapshot, needle: &str) -> bool {
        snap.badge_indices.iter().any(|&idx| {
            self.badges
                .get(usize::from(idx))
                .is_some_and(|b| b.badge_id == needle)
        })
    }

    /// M65.2: 基于当前在场阵容真实身高、内线护框与外线机动性动态绑定 5 人联防职责（0-alloc、与 roster rank / slot 顺序解耦）。
    /// 返回值 `roles[pos_idx]`：4=中路护框轴心，0/1=上线双卫（外防/机动最优两人），2/3=底线两翼。
    pub fn assign_zone_roles(&self, team_idx: usize) -> [u8; 5] {
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let mut roles = [0u8; 5];
        let mut taken = [false; 5];

        // 1. 选出中路护框轴心（zone role = 4）：身高 + 内防 + 盖帽综合最高
        let mut anchor_pos = 4usize;
        let mut best_anchor = f64::NEG_INFINITY;
        for (pos, &r) in lineup.iter().enumerate().rev() {
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let score = snap.physical.height_cm * 1.6
                + f64::from(snap.attributes[AttrIdx::InteriorDefense]) * 1.1
                + f64::from(snap.attributes[AttrIdx::Block]) * 0.9;
            if score > best_anchor {
                best_anchor = score;
                anchor_pos = pos;
            }
        }
        roles[anchor_pos] = 4;
        taken[anchor_pos] = true;

        // 2. 在剩余 4 人中选出上线双卫（zone role = 0, 1）：外防 + 横移 + 速度最高且身高较矮的两人
        for target_role in [0u8, 1u8] {
            let mut best_pos = None;
            let mut best_perim = f64::NEG_INFINITY;
            for (pos, &r) in lineup.iter().enumerate() {
                if taken[pos] {
                    continue;
                }
                let score = if r == ROSTER_IDX_NONE {
                    -1000.0 - pos as f64
                } else {
                    let snap = &self.teams[team_idx].players[usize::from(r) % 15];
                    f64::from(snap.attributes[AttrIdx::PerimeterDefense]) * 1.2
                        + f64::from(snap.attributes[AttrIdx::LateralAgility]) * 1.0
                        + f64::from(snap.attributes[AttrIdx::TopSpeed]) * 0.8
                        - snap.physical.height_cm * 0.35
                };
                if score > best_perim {
                    best_perim = score;
                    best_pos = Some(pos);
                }
            }
            if let Some(p) = best_pos {
                roles[p] = target_role;
                taken[p] = true;
            }
        }

        // 3. 剩余 2 人分配为底线两翼（zone role = 2, 3）
        let mut next_wing = 2u8;
        for pos in 0..5 {
            if !taken[pos] {
                roles[pos] = next_wing.min(3);
                next_wing = next_wing.saturating_add(1);
            }
        }
        roles
    }

    /// 赛前/阵容级 5 人防守角色分配（0-alloc、Home/Away 对称、仅读公开球探属性与己方对位）。
    pub fn assign_defensive_roles(&self, team_idx: usize) -> [DefensiveRole; 5] {
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let opp_idx = 1 - team_idx;
        let opp_lineup = self.state.team_states[opp_idx].active_lineup_slots;
        let matchups = self.state.defense_plans[team_idx].matchups();
        let mut roles = [DefensiveRole::SwitchWing; 5];
        let mut assigned = [false; 5];

        let mut active_slots = [0usize; 5];
        let mut active_count = 0usize;
        for (pos, &r) in lineup.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                active_slots[active_count] = pos;
                active_count += 1;
            }
        }
        if active_count == 0 {
            return roles;
        }

        // 1. RimAnchor：综合护框、盖帽与身高最强的大个子
        let mut best_rim = None;
        let mut best_rim_score = f32::NEG_INFINITY;
        for &s in &active_slots[..active_count] {
            let snap = &self.teams[team_idx].players[usize::from(lineup[s]) % 15];
            let h_norm = ((snap.physical.height_cm as f32 - 192.0) / 26.0).clamp(0.0, 1.2);
            let score = f32::from(snap.attributes[AttrIdx::InteriorDefense]) * 0.42
                + f32::from(snap.attributes[AttrIdx::Block]) * 0.38
                + h_norm * 32.0;
            if score > best_rim_score {
                best_rim_score = score;
                best_rim = Some(s);
            }
        }
        if let Some(s) = best_rim {
            roles[s] = DefensiveRole::RimAnchor;
            assigned[s] = true;
        }

        // 2. OffBallChaser：对位对手最强外线三分威胁（ThreePoint >= 80）且自身绕掩护/外线防守靠前的防守人
        let mut best_chaser = None;
        let mut best_chaser_score = f32::NEG_INFINITY;
        for &s in &active_slots[..active_count] {
            if assigned[s] {
                continue;
            }
            let o_pos = usize::from(matchups[s]).min(4);
            let o_r = opp_lineup[o_pos];
            let opp_three = if o_r != ROSTER_IDX_NONE {
                f32::from(
                    self.teams[opp_idx].players[usize::from(o_r) % 15].attributes
                        [AttrIdx::ThreePoint],
                )
            } else {
                0.0
            };
            if opp_three < 80.0 {
                continue;
            }
            let snap = &self.teams[team_idx].players[usize::from(lineup[s]) % 15];
            let score = opp_three * 0.65
                + f32::from(snap.attributes[AttrIdx::ScreenNavigation]) * 0.25
                + f32::from(snap.attributes[AttrIdx::DefCloseout]) * 0.20;
            if score > best_chaser_score {
                best_chaser_score = score;
                best_chaser = Some(s);
            }
        }
        if let Some(s) = best_chaser {
            roles[s] = DefensiveRole::OffBallChaser;
            assigned[s] = true;
        }

        // 3. PoaStopper：剩余球员中外线领防 + 横移敏捷 + 绕掩护最强者
        let mut best_poa = None;
        let mut best_poa_score = f32::NEG_INFINITY;
        for &s in &active_slots[..active_count] {
            if assigned[s] {
                continue;
            }
            let snap = &self.teams[team_idx].players[usize::from(lineup[s]) % 15];
            let score = f32::from(snap.attributes[AttrIdx::PerimeterDefense]) * 0.45
                + f32::from(snap.attributes[AttrIdx::LateralAgility]) * 0.30
                + f32::from(snap.attributes[AttrIdx::ScreenNavigation]) * 0.25;
            if score > best_poa_score {
                best_poa_score = score;
                best_poa = Some(s);
            }
        }
        if let Some(s) = best_poa {
            roles[s] = DefensiveRole::PoaStopper;
            assigned[s] = true;
        }

        // 4. Roamer：剩余球员中协防智商 + 抢断 + 对位非射手优势最强者
        let mut best_roamer = None;
        let mut best_roamer_score = f32::NEG_INFINITY;
        for &s in &active_slots[..active_count] {
            if assigned[s] {
                continue;
            }
            let snap = &self.teams[team_idx].players[usize::from(lineup[s]) % 15];
            let o_pos = usize::from(matchups[s]).min(4);
            let o_r = opp_lineup[o_pos];
            let opp_three = if o_r != ROSTER_IDX_NONE {
                f32::from(
                    self.teams[opp_idx].players[usize::from(o_r) % 15].attributes
                        [AttrIdx::ThreePoint],
                )
            } else {
                75.0
            };
            let non_shooter_bonus = (85.0 - opp_three).max(0.0) * 0.55;
            let score = f32::from(snap.attributes[AttrIdx::HelpDefenseIq]) * 0.45
                + f32::from(snap.attributes[AttrIdx::Steal]) * 0.25
                + f32::from(snap.attributes[AttrIdx::InteriorDefense]) * 0.20
                + non_shooter_bonus;
            if score > best_roamer_score {
                best_roamer_score = score;
                best_roamer = Some(s);
            }
        }
        if let Some(s) = best_roamer {
            roles[s] = DefensiveRole::Roamer;
        }

        roles
    }

    pub fn assign_lineup_roles(&self, team_idx: usize) -> [OffensiveRole; 5] {
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let tactics = &self.teams[team_idx].tactics;
        let mut roles = [OffensiveRole::CornerSpacer; 5];
        let mut assigned = [false; 5];

        let mut active_slots = [0usize; 5];
        let mut active_len = 0usize;
        for (slot, &r) in lineup.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                active_slots[active_len] = slot;
                active_len += 1;
            }
        }
        if active_len == 0 {
            return roles;
        }
        if active_len == 1 {
            roles[active_slots[0]] = OffensiveRole::PrimaryInitiator;
            return roles;
        }

        // 1. 识别前场内线大个（最多 2 人，3v3/2v2 最多 1 人；严格基于体型/力量/掩护/护框，不误判高大外线侧翼）
        let max_bigs = if active_len >= 5 { 2 } else { 1 };
        let mut big_candidates: [(usize, f64); 5] = [(0, -1.0); 5];
        let mut big_cand_len = 0usize;
        let mut fallback_big: Option<(usize, f64)> = None;

        for &slot in &active_slots[..active_len] {
            let r = lineup[slot];
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let h = snap.physical.height_cm;
            let w = snap.physical.weight_kg;
            let str_v = f64::from(snap.attributes[AttrIdx::Strength]);
            let scr_v = f64::from(snap.attributes[AttrIdx::ScreenSetting]);
            let int_v = f64::from(snap.attributes[AttrIdx::InteriorDefense]);
            let roll_t = snap.tendencies.pnr_roll_vs_pop;

            let h_term = ((h - 194.0) / 24.0).clamp(0.0, 1.2);
            let w_term = ((w - 92.0) / 26.0).clamp(0.0, 1.2);
            let frontcourt_score = h_term * 0.28
                + w_term * 0.24
                + (scr_v / 99.0) * 0.24
                + (str_v / 99.0) * 0.14
                + (int_v / 99.0) * 0.10;

            if fallback_big.is_none_or(|(_, bs)| frontcourt_score > bs) {
                fallback_big = Some((slot, frontcourt_score));
            }
            let qualifies_big = (h >= 203.0 && (scr_v >= 72.0 || w >= 102.0 || roll_t >= 0.65))
                || (w >= 102.0 && scr_v >= 80.0 && str_v >= 82.0);
            if qualifies_big {
                big_candidates[big_cand_len] = (slot, frontcourt_score);
                big_cand_len += 1;
            }
        }
        // 简单定长降序排序（0-alloc）
        for i in 0..big_cand_len {
            let mut best = i;
            for j in (i + 1)..big_cand_len {
                if big_candidates[j].1 > big_candidates[best].1 {
                    best = j;
                }
            }
            big_candidates.swap(i, best);
        }
        if big_cand_len == 0 && active_len >= 4 {
            if let Some(fb) = fallback_big {
                big_candidates[0] = fb;
                big_cand_len = 1;
            }
        }

        let pick_bigs = big_cand_len.min(max_bigs);
        for &(slot, _) in &big_candidates[..pick_bigs] {
            let r = lineup[slot];
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let tp = snap.attributes[AttrIdx::ThreePoint];
            let pv = snap.attributes[AttrIdx::PassVision];
            let pa = snap.attributes[AttrIdx::PassAccuracy];
            let roll_t = snap.tendencies.pnr_roll_vs_pop;
            let pass_t = snap.tendencies.pass_vs_shoot;
            let z34 = snap.tendencies.zone_weights[3] + snap.tendencies.zone_weights[4];
            let has_dimer = self.player_has_badge(snap, "b04_dimer");

            let is_hub =
                (pv >= 84 && pa >= 80) || (pv >= 80 && pass_t >= 0.65) || (has_dimer && pv >= 80);
            let is_pop = tp >= 76 && (roll_t <= 0.48 || z34 >= 0.34);

            roles[slot] = if is_hub {
                OffensiveRole::HighPostHub
            } else if is_pop {
                OffensiveRole::PopStretchBig
            } else {
                OffensiveRole::RollBig
            };
            assigned[slot] = true;
        }

        // 2. 战术概念驱动角色绑定（Concept-Aware Role Binding）：
        // 在 SplitAction / HornsAction 下，若已存在高位轴心（HighPostHub）且外线有 >= 2 名合格持球手，
        // 优先把全队最高三分+无球移动的精英射手绑定为 MovementShooter，释放无球绕掩护体系，
        // 再由次级持球手担任 PrimaryInitiator；切换到 HighPnrSpread / FiveOutMotion 等概念时则先定主控。
        let offball_shooter_first = false;

        let pick_best_shooter = |assigned: &[bool; 5]| -> Option<(usize, f64)> {
            let mut best_shooter: Option<(usize, f64)> = None;
            for &slot in &active_slots[..active_len] {
                if assigned[slot] {
                    continue;
                }
                let r = lineup[slot];
                let snap = &self.teams[team_idx].players[usize::from(r) % 15];
                let tp = f64::from(snap.attributes[AttrIdx::ThreePoint]);
                if tp < 74.0 {
                    continue;
                }
                let cs = f64::from(snap.attributes[AttrIdx::CatchAndShoot]);
                let obm = f64::from(snap.attributes[AttrIdx::OffBallMovement]);
                let z34 = snap.tendencies.zone_weights[3] + snap.tendencies.zone_weights[4];
                let pullup_pref = 1.0 - snap.tendencies.drive_vs_pullup;
                let badge_bonus = if self.player_has_badge(snap, "b01_catch_shoot") {
                    6.0
                } else {
                    0.0
                } + if self.player_has_badge(snap, "b02_corner_specialist") {
                    4.0
                } else {
                    0.0
                };
                let score = tp * 0.42
                    + cs * 0.24
                    + obm * 0.14
                    + z34 * 35.0
                    + pullup_pref * 18.0
                    + badge_bonus;
                if best_shooter.is_none_or(|(_, bs)| score > bs) {
                    best_shooter = Some((slot, score));
                }
            }
            best_shooter
        };

        let pick_best_initiator = |assigned: &[bool; 5]| -> Option<(usize, f64)> {
            let mut best_init: Option<(usize, f64)> = None;
            for &slot in &active_slots[..active_len] {
                if assigned[slot] {
                    continue;
                }
                let r = lineup[slot];
                let rank = usize::from(r) % 15;
                let snap = &self.teams[team_idx].players[rank];
                let bh = f64::from(snap.attributes[AttrIdx::BallHandle]);
                let pv = f64::from(snap.attributes[AttrIdx::PassVision]);
                let pa = f64::from(snap.attributes[AttrIdx::PassAccuracy]);
                let tp = f64::from(snap.attributes[AttrIdx::ThreePoint]);
                let handler_bonus = tactics
                    .primary_handlers
                    .as_slice()
                    .iter()
                    .position(|&h| usize::from(h) == rank)
                    .map_or(0.0, |pos| (26.0 - (pos as f64) * 5.0).max(12.0));
                let score = bh * 0.40 + pv * 0.30 + pa * 0.20 + tp * 0.10 + handler_bonus;
                if best_init.is_none_or(|(_, bs)| score > bs) {
                    best_init = Some((slot, score));
                }
            }
            best_init
        };

        if offball_shooter_first {
            if let Some((sh_slot, _)) = pick_best_shooter(&assigned) {
                roles[sh_slot] = OffensiveRole::MovementShooter;
                assigned[sh_slot] = true;
            }
            if let Some((init_slot, _)) = pick_best_initiator(&assigned) {
                roles[init_slot] = OffensiveRole::PrimaryInitiator;
                assigned[init_slot] = true;
            } else {
                let fallback_slot = active_slots[0];
                roles[fallback_slot] = OffensiveRole::PrimaryInitiator;
                assigned[fallback_slot] = true;
            }
        } else {
            if let Some((init_slot, _)) = pick_best_initiator(&assigned) {
                roles[init_slot] = OffensiveRole::PrimaryInitiator;
                assigned[init_slot] = true;
            } else {
                // 极端 2v2 全内线场景回退：让最高持球/传球能力的活跃槽位担任发起点
                let fallback_slot = active_slots[0];
                roles[fallback_slot] = OffensiveRole::PrimaryInitiator;
                assigned[fallback_slot] = true;
            }
            if let Some((sh_slot, _)) = pick_best_shooter(&assigned) {
                roles[sh_slot] = OffensiveRole::MovementShooter;
                assigned[sh_slot] = true;
            }
        }

        let mut best_creator: Option<(usize, f64)> = None;
        for &slot in &active_slots[..active_len] {
            if assigned[slot] {
                continue;
            }
            let r = lineup[slot];
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let bh = f64::from(snap.attributes[AttrIdx::BallHandle]);
            let drive_t = snap.tendencies.drive_vs_pullup;
            if bh < 72.0 && drive_t < 0.50 {
                continue;
            }
            let lay = f64::from(snap.attributes[AttrIdx::Layup]);
            let pv = f64::from(snap.attributes[AttrIdx::PassVision]);
            let ods = f64::from(snap.attributes[AttrIdx::OffDribbleShot]);
            let score = bh * 0.35 + drive_t * 36.0 + lay * 0.22 + pv * 0.18 + ods * 0.15;
            if best_creator.is_none_or(|(_, bs)| score > bs) {
                best_creator = Some((slot, score));
            }
        }
        if let Some((cr_slot, _)) = best_creator {
            roles[cr_slot] = OffensiveRole::SecondaryCreator;
            assigned[cr_slot] = true;
        }

        for &slot in &active_slots[..active_len] {
            if !assigned[slot] {
                roles[slot] = OffensiveRole::CornerSpacer;
                assigned[slot] = true;
            }
        }
        roles
    }

    /// 当前进攻情境路由：只基于公开比赛状态、己方回合状态与公开可观测的对手阵型。
    pub(in crate::engine) fn current_offensive_situation(
        &self,
        team_idx: usize,
        is_ato_inbound: bool,
        live_transition: bool,
    ) -> GameSituation {
        let ledger = &self.action_ledgers[team_idx];
        if !live_transition && (is_ato_inbound || ledger.ato_pending) {
            return GameSituation::Ato;
        }
        if self.state.quarter >= 4 && self.state.game_clock_ds <= 1800 {
            return GameSituation::Clutch;
        }
        if self.state.game_phase == GamePhase::InboundSetup {
            if let Some(inbound) = self.state.inbound_context {
                match inbound.spot {
                    InboundSpot::BackcourtEndline => return GameSituation::Blob,
                    InboundSpot::FrontcourtSideline28ft
                    | InboundSpot::FreeThrowLineExtended
                    | InboundSpot::FibaFrontcourtThrowInLine => return GameSituation::Slob,
                    _ => {}
                }
            }
        }
        if self.observe_zone_shell_from_belief(team_idx) {
            return GameSituation::VsZone;
        }
        if self.observe_full_court_press_from_belief(team_idx) {
            return GameSituation::VsFullCourtPress;
        }
        if self.state.transition_window_ds[team_idx] > 0 {
            return GameSituation::EarlyTransition;
        }
        GameSituation::RegularHalfcourt
    }

    /// 依据已编译球队情境档案、本场 ActionEfficiencyLedger 与防连发衰减计算动作权重。
    pub fn compute_dynamic_action_weights(
        &self,
        team_idx: usize,
        situation: GameSituation,
    ) -> [f64; MAX_ACTIONS] {
        let mut weights = [0.0_f64; MAX_ACTIONS];
        let Some(catalog) = self.tactical_catalog.as_ref() else {
            return weights;
        };
        let Some(team) = catalog
            .team_gameplans
            .iter()
            .find(|plan| usize::from(plan.team_id) == team_idx)
        else {
            return weights;
        };
        let Some(profile) = team
            .situational_profiles
            .iter()
            .find(|profile| profile.situation == situation)
            .or_else(|| {
                team.situational_profiles
                    .iter()
                    .find(|profile| profile.situation == GameSituation::RegularHalfcourt)
            })
        else {
            return weights;
        };
        let ledger = &self.action_ledgers[team_idx];
        for &(id, weight) in &profile.action_weights {
            let idx = usize::from(id);
            if idx >= MAX_ACTIONS
                || !weight.is_finite()
                || weight <= 0.0
                || catalog.action(id).is_none()
            {
                continue;
            }
            let attempts = f64::from(ledger.attempts[idx]);
            let points = f64::from(ledger.points[idx]);
            let ppp = (points + 4.2) / (attempts + 4.0);
            let eff_factor = (ppp / 1.05).clamp(0.65, 1.35);
            let mut mass = f64::from(weight) * eff_factor;
            if ledger.last_possession_id != u32::MAX && ledger.last_action == id {
                mass *= if ledger.consecutive_same >= 2 {
                    0.42
                } else {
                    0.70
                };
            }
            weights[idx] = mass;
        }
        weights
    }

    fn sample_action_from_weights(
        seed: u64,
        team_idx: usize,
        possession_id: u32,
        situation: GameSituation,
        weights: &[f64; MAX_ACTIONS],
    ) -> Option<u16> {
        let mut total = 0.0_f64;
        for &w in weights {
            if w > 0.0 {
                total += w;
            }
        }
        if total <= 0.0 {
            return None;
        }
        let hash_in = seed
            ^ ((team_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95))
            ^ (u64::from(possession_id).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ ((situation as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
        let u = splitmix64_unit(hash_in) * total;
        let mut acc = 0.0_f64;
        let mut last = None;
        for (id, &w) in weights.iter().enumerate() {
            if w <= 0.0 {
                continue;
            }
            last = Some(id as u16);
            acc += w;
            if u < acc {
                return Some(id as u16);
            }
        }
        last
    }

    /// 新进攻回合建立时结算上一回合得分效率并按情境与贝叶斯账本选择本回合动作（0-alloc）。
    pub(in crate::engine) fn advance_play_pool_for_possession(
        &mut self,
        off_idx: usize,
        is_ato_inbound: bool,
        live_transition: bool,
    ) {
        let poss_id = self.state.possession_id;
        let cur_score = self.state.team_states[off_idx].score_on_court;

        if self.action_ledgers[off_idx].last_possession_id != u32::MAX
            && self.action_ledgers[off_idx].last_possession_id != poss_id
        {
            let delta =
                cur_score.saturating_sub(self.action_ledgers[off_idx].last_possession_score);
            let idx = usize::from(self.action_ledgers[off_idx].last_action);
            if idx < MAX_ACTIONS {
                self.action_ledgers[off_idx].attempts[idx] =
                    self.action_ledgers[off_idx].attempts[idx].saturating_add(1);
                self.action_ledgers[off_idx].points[idx] =
                    self.action_ledgers[off_idx].points[idx].saturating_add(delta);
            }
        }
        let is_ato =
            !live_transition && (is_ato_inbound || self.action_ledgers[off_idx].ato_pending);
        if is_ato {
            self.action_ledgers[off_idx].ato_pending = false;
            self.action_ledgers[1 - off_idx].ato_pending = false;
        }

        if self.action_ledgers[off_idx].last_possession_id != poss_id {
            let situation =
                self.current_offensive_situation(off_idx, is_ato_inbound, live_transition);
            let forced = self.state.pending_next_play_id[off_idx]
                .take()
                .and_then(|name| {
                    self.tactical_catalog
                        .as_ref()?
                        .action_by_name(name)
                        .map(|action| action.action_id)
                });
            let chosen = forced.or_else(|| {
                let weights = self.compute_dynamic_action_weights(off_idx, situation);
                Self::sample_action_from_weights(self.seed, off_idx, poss_id, situation, &weights)
            });
            if let Some(action_id) = chosen {
                if let Some(action) = self
                    .tactical_catalog
                    .as_ref()
                    .and_then(|catalog| catalog.action(action_id))
                {
                    self.state.active_play_id[off_idx] = action.name;
                }
                let ledger = &mut self.action_ledgers[off_idx];
                if ledger.last_possession_id != u32::MAX && ledger.last_action == action_id {
                    ledger.consecutive_same = ledger.consecutive_same.saturating_add(1);
                } else {
                    ledger.consecutive_same = 1;
                }
                ledger.last_action = action_id;
            }
            let ledger = &mut self.action_ledgers[off_idx];
            ledger.last_possession_id = poss_id;
            ledger.last_possession_score = cur_score;
        }
    }

    /// 评估当前动作节点的一条公开防守阅读分支（严格只读公开观测信息，0-alloc）。
    fn branch_condition_matches(
        &self,
        off_idx: usize,
        cond: crate::tactical_ir::BranchCondition,
        denied_or_stalled: bool,
        is_screen_step: bool,
    ) -> bool {
        match cond {
            crate::tactical_ir::BranchCondition::DefenseSwitch => {
                is_screen_step && self.intent.observed_coverage[off_idx] == 2
            }
            crate::tactical_ir::BranchCondition::DefenseDrop => {
                is_screen_step && self.intent.observed_coverage[off_idx] == 1
            }
            crate::tactical_ir::BranchCondition::DefenseBlitz => {
                (is_screen_step && self.intent.observed_coverage[off_idx] == 3)
                    || self.detect_physical_blitz(off_idx).is_some()
            }
            crate::tactical_ir::BranchCondition::DefenseZone => {
                self.observe_zone_shell_from_belief(off_idx)
            }
            crate::tactical_ir::BranchCondition::DeniedOrStall => denied_or_stalled,
        }
    }

    /// 当当前动作图执行到终态且进攻时间充裕时，仅在持球人具备战术发起权（主控/战术轴心且位于前场外线发起区）
    /// 时衔接下一套二次动作（Secondary Action）；终结位在底角或油漆区持球时直接进入自由阅读，不原地乱换战术（0-alloc）。
    fn try_chain_next_action(
        &mut self,
        off_idx: usize,
        current_action_id: u16,
        context: &crate::tactical_ir::ActiveTacticalContext,
    ) {
        let chain_st = &mut self.play_chain_states[off_idx];
        if chain_st.last_poss_id != self.state.possession_id {
            chain_st.last_poss_id = self.state.possession_id;
            chain_st.chains_this_poss = 0;
        }
        // 单回合最多衔接 1 次二次进攻（Secondary Action），随后自然进入自由阅读（Read & React）
        if chain_st.chains_this_poss >= 1 {
            return;
        }
        let Some(sc_ds) = self.state.shot_clock_ds else {
            return;
        };
        if self.state.ball.ball_state == crate::enums::BallState::PassFlight
            || self.state.screen_ready_ticks[off_idx] > 0
            || self.state.play_screen_contact_ds[off_idx] > 0
        {
            return;
        }
        let Some(owner_slot) = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)
        else {
            return;
        };
        let owner_r = self.state.team_states[off_idx].active_lineup_slots[owner_slot % 5];
        if owner_r != ROSTER_IDX_NONE
            && self.state.players[usize::from(owner_r)].action_state == PlayerActionState::Drive
        {
            return;
        }
        let current_action = self
            .tactical_catalog
            .as_ref()
            .and_then(|c| c.action(current_action_id));
        if !self.slot_can_initiate_play(off_idx, owner_slot, context, current_action) {
            return;
        }
        let read = self.offensive_read_context(off_idx, owner_slot, sc_ds);
        let explicit_next = read
            .chained_action_id
            .filter(|&id| id != current_action_id)
            .and_then(|next_id| {
                let catalog = self.tactical_catalog.as_ref()?;
                let next_action = catalog.action(next_id)?;
                (sc_ds >= next_action.min_shot_clock_ds).then_some(next_action.name)
            });
        let half_shot_clock_ds = self.ruleset.clocks.full_shot_clock_ds / 2;
        let next_name = explicit_next.or_else(|| {
            if sc_ds < half_shot_clock_ds {
                return None;
            }
            let situation = self.active_offensive_situation(off_idx);
            let mut weights = self.compute_dynamic_action_weights(off_idx, situation);
            let catalog = self.tactical_catalog.as_ref()?;
            for (idx, w) in weights.iter_mut().enumerate() {
                if *w <= 0.0 || idx as u16 == current_action_id {
                    *w = 0.0;
                    continue;
                }
                let valid = catalog.action(idx as u16).is_some_and(|act| {
                    let is_inbound = act.steps[0].as_ref().is_some_and(|s0| {
                        s0.primitives
                            .iter()
                            .flatten()
                            .any(|pr| matches!(pr, CompiledCoopPrimitive::InboundClear { .. }))
                    });
                    !is_inbound && sc_ds >= act.min_shot_clock_ds
                });
                if !valid {
                    *w = 0.0;
                }
            }
            let picked = Self::sample_action_from_weights(
                self.seed ^ u64::from(self.state.sim_tick).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                off_idx,
                self.state.possession_id,
                situation,
                &weights,
            )?;
            catalog.action(picked).map(|a| a.name)
        });
        if let Some(name) = next_name {
            self.state.active_play_id[off_idx] = name;
            self.state.play_phase_idx[off_idx] = 0;
            self.state.play_phase_elapsed_ds[off_idx] = 0;
            self.play_chain_states[off_idx].chains_this_poss =
                self.play_chain_states[off_idx].chains_this_poss.saturating_add(1);
        }
    }

    /// 基于公开 WorldBelief 与物理事件推进当前编译动作图（DAG 分支 + 真实 chain_action 流转，0-alloc）。
    pub(in crate::engine) fn step_tactical_action(&mut self, off_idx: usize) {
        let Some(context) =
            self.tactical_context(off_idx, self.active_offensive_situation(off_idx))
        else {
            return;
        };
        let Some(step_count) = self
            .tactical_catalog
            .as_ref()
            .and_then(|catalog| catalog.action(context.action_id))
            .map(|action| action.step_count)
        else {
            return;
        };
        let step_idx = usize::from(self.state.play_phase_idx[off_idx]);
        if step_idx >= usize::from(step_count) {
            self.try_chain_next_action(off_idx, context.action_id, &context);
            return;
        }
        let Some((step_copy, advance_on, default_next, branch_count, branches, is_inbound_action)) =
            self.tactical_catalog.as_ref().and_then(|catalog| {
                let action = catalog.action(context.action_id)?;
                let step = action.steps.get(step_idx)?.as_ref()?;
                let step0_inbound = action.steps[0].as_ref().is_some_and(|s0| {
                    s0.primitives
                        .iter()
                        .flatten()
                        .any(|pr| matches!(pr, CompiledCoopPrimitive::InboundClear { .. }))
                });
                Some((
                    step.clone(),
                    step.advance_on,
                    step.default_next,
                    step.branch_count,
                    step.branches,
                    step0_inbound,
                ))
            })
        else {
            return;
        };
        let owner_slot_opt = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&owner| owner < 10 && owner / 5 == off_idx);
        let owner_role = owner_slot_opt
            .map(|owner| context.role_bindings[owner % 5])
            .unwrap_or(u16::MAX);
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);

        // 半场阵地战术必须等进攻方真正落入前场（球进前场、至少 4 名进攻球员跨过中线 x=0），
        // 且若起手步是持球挡拆/手递手发起，在进攻时间充裕时等待指定持球发起人接球后再启动 Step 0 计时。
        // 球已在投篮飞行途中时，战术步已进入终结结算，不再推进计时或误判超时阻塞。
        if self.state.ball.ball_state == crate::enums::BallState::ShotFlight {
            return;
        }
        if !is_inbound_action
            && self.state.game_phase == GamePhase::LiveBall
            && self.state.possession_tick > 0
        {
            if !self.state.ball_in_frontcourt {
                return;
            }
            if step_idx == 0 && self.state.play_phase_elapsed_ds[off_idx] == 0 {
                let mut fc_players = 0u8;
                for &r in &self.state.team_states[off_idx].active_lineup_slots {
                    if r != ROSTER_IDX_NONE
                        && self.state.players[usize::from(r)].x_m * attack_dir >= 0.0
                    {
                        fc_players += 1;
                    }
                }
                if fc_players < 4 {
                    return;
                }
                let just_completed_pass = self.state.ball.last_pass_completed_tick
                    == self.state.sim_tick
                    && self.state.ball.last_pass_completed_tick > 0;
                if !just_completed_pass {
                    if let Some(init_role) = Self::step_onball_initiator_role(&step_copy) {
                        if owner_role != init_role {
                            if let Some(init_slot) =
                                self.find_slot_for_role(off_idx, &context.role_bindings, init_role)
                            {
                                let cap_ds =
                                    (self.ruleset.clocks.full_shot_clock_ds / 6).max(20) as u8;
                                let entry_eta =
                                    self.physical_entry_pass_eta_ds(off_idx, init_slot, cap_ds);
                                // 仅在传球飞行中或物理传球到位时间窗内等待指定发起人接球，避免被封锁时无声空耗
                                if self.state.ball.ball_state
                                    == crate::enums::BallState::PassFlight
                                    || self.state.possession_tick <= entry_eta
                                {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
        self.record_chain_transition(
            off_idx,
            context.action_id,
            step_idx as u8,
            crate::engine::l3_cognition::LinkStatus::Active,
            crate::engine::l3_cognition::BlockReason::None,
            0xFF,
            step_idx as u8,
            self.state.play_phase_elapsed_ds[off_idx],
        );
        if self.state.ball.ball_state != crate::enums::BallState::PassFlight {
            self.state.play_phase_elapsed_ds[off_idx] =
                self.state.play_phase_elapsed_ds[off_idx].saturating_add(1);
        }
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];
        let step_start_tick = self
            .state
            .sim_tick
            .saturating_sub(u32::from(self.state.play_phase_elapsed_ds[off_idx]));
        let recent_pass = self.state.ball.last_pass_completed_tick >= step_start_tick
            && self.state.ball.last_pass_completed_tick > 0;

        let step_has_ball_screen = step_copy
            .primitives
            .iter()
            .flatten()
            .any(|pr| matches!(pr, CompiledCoopPrimitive::BallScreen { .. }));
        let is_screen_step = Self::step_has_screen_primitive(&step_copy);

        // 严格按本步指定的 (screener_role, handler/beneficiary_role) 匹配真实掩护物理观测，
        // 并结合 handler_cleared_screen_plane 识别防沉退/绕后（Under/Drop）零碰撞借掩护成功。
        let mut matched_screen_ready = false;
        let mut matched_screen_contact = false;
        let mut matched_screen_used = false;
        let mut matched_cleared_plane = false;
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let role_to_pos = |role_id: u16| -> Option<usize> {
            (0..5).find(|&p| lineup[p] != ROSTER_IDX_NONE && context.role_bindings[p] == role_id)
        };
        for prim in step_copy.primitives.iter().flatten() {
            let (s_role, b_role, expect_on_ball) = match *prim {
                CompiledCoopPrimitive::BallScreen {
                    screener_role,
                    handler_role,
                    ..
                } => (screener_role, handler_role, true),
                CompiledCoopPrimitive::OffBallScreen {
                    screener_role,
                    beneficiary_role,
                    ..
                } => (screener_role, beneficiary_role, false),
                _ => continue,
            };
            let (Some(s_pos), Some(b_pos)) = (role_to_pos(s_role), role_to_pos(b_role)) else {
                continue;
            };
            let s_roster = lineup[s_pos];
            let b_roster = lineup[b_pos];
            for obs in self.screen_observations.iter().flatten() {
                if obs.on_ball == expect_on_ball
                    && obs.screener == s_roster
                    && obs.beneficiary == b_roster
                {
                    if obs.ready {
                        matched_screen_ready = true;
                        let sp = &self.state.players[usize::from(s_roster)];
                        let bp = &self.state.players[usize::from(b_roster)];
                        if let (Some((_, s_hw)), Some((b_v, b_hw))) = (
                            self.slot_kinematics(off_idx * 5 + s_pos),
                            self.slot_kinematics(off_idx * 5 + b_pos),
                        ) {
                            let span =
                                crate::engine::l3_cognition::chain_physics::rigid_clearance_m(
                                    b_hw, s_hw,
                                );
                            if crate::engine::l3_cognition::chain_physics::handler_cleared_screen_plane(
                                [bp.x_m, bp.y_m],
                                [bp.vx_m_s, bp.vy_m_s],
                                [sp.x_m, sp.y_m],
                                rim_xy,
                                span,
                                b_v,
                            ) {
                                matched_cleared_plane = true;
                            }
                        }
                    }
                    if obs.contact {
                        matched_screen_contact = true;
                    }
                    if obs.used {
                        matched_screen_used = true;
                    }
                }
            }
        }

        let setup_eta_ds =
            self.step_physical_setup_eta_ds(off_idx, &step_copy, &context.role_bindings);
        let (primary_event, timed_out) = match advance_on {
            CompiledStepAdvanceCond::ScreenPlanted { timeout_ds } => {
                // 持球掩护需角色匹配且已借用/接触/越过掩护面或稳定站定 >= 2 tick，避免 1 tick 闪烁提前跳步；
                // 无球掩护角色匹配立定即生效。
                let planted_ok = matched_screen_ready
                    && (matched_screen_used
                        || matched_screen_contact
                        || matched_cleared_plane
                        || !step_has_ball_screen
                        || elapsed >= 2);
                (planted_ok, elapsed >= timeout_ds.max(setup_eta_ds))
            }
            CompiledStepAdvanceCond::ScreenContact { timeout_ds } => {
                // 真实篮球中防绕后/沉退（Under/Drop）不产生身体碰撞，只要持球人借立定掩护越过墙面同样算掩护生效。
                let engaged_ok = matched_screen_contact
                    || matched_screen_used
                    || (matched_screen_ready && matched_cleared_plane);
                (engaged_ok, elapsed >= timeout_ds.max(setup_eta_ds))
            }
            CompiledStepAdvanceCond::PassCompleted {
                role_id,
                timeout_ds,
            } => (
                recent_pass && owner_role == role_id,
                elapsed >= timeout_ds.max(setup_eta_ds),
            ),
            CompiledStepAdvanceCond::DhoHandoff { timeout_ds } => {
                let handoff_pass = if recent_pass && owner_role != u16::MAX {
                    let passer_role = self.state.ball.last_passer_roster_idx.and_then(|pr| {
                        (0..5)
                            .find(|&p| lineup[p] == pr)
                            .map(|p| context.role_bindings[p])
                    });
                    let matches_dho_pair = step_copy.primitives.iter().flatten().any(|pr| {
                        matches!(
                            *pr,
                            CompiledCoopPrimitive::Dho {
                                handler_role,
                                receiver_role,
                                ..
                            } if receiver_role == owner_role
                                && passer_role == Some(handler_role)
                        )
                    });
                    let close_handoff = self
                        .state
                        .ball
                        .last_passer_roster_idx
                        .zip(self.state.ball.owner_slot)
                        .is_some_and(|(passer_r, owner_s)| {
                            let owner_pos = usize::from(owner_s) % 5;
                            let owner_r = lineup[owner_pos];
                            if owner_r == ROSTER_IDX_NONE {
                                return false;
                            }
                            let pp = &self.state.players[usize::from(passer_r) % 30];
                            let op = &self.state.players[usize::from(owner_r) % 30];
                            let p_snap = &self.teams[off_idx].players[usize::from(passer_r) % 15];
                            let o_snap = &self.teams[off_idx].players[usize::from(owner_r) % 15];
                            let reach = crate::engine::l3_cognition::chain_physics::handoff_reach_m(
                                p_snap.physical.wingspan_cm,
                                o_snap.physical.wingspan_cm,
                            );
                            let cur_dist = libm::hypot(pp.x_m - op.x_m, pp.y_m - op.y_m);
                            // 回溯 1 tick 交接瞬时位置，避免高速手递手交接后瞬间分离导致漏判
                            let dt = crate::engine::l3_cognition::chain_physics::SIM_TICK_DT_S;
                            let prev_px = pp.x_m - pp.vx_m_s * dt;
                            let prev_py = pp.y_m - pp.vy_m_s * dt;
                            let prev_ox = op.x_m - op.vx_m_s * dt;
                            let prev_oy = op.y_m - op.vy_m_s * dt;
                            let handoff_dist = libm::hypot(prev_px - prev_ox, prev_py - prev_oy);
                            cur_dist <= reach || handoff_dist <= reach
                        });
                    close_handoff && matches_dho_pair
                } else {
                    false
                };
                (handoff_pass, elapsed >= timeout_ds.max(setup_eta_ds))
            }
            // 固定节拍/落位步时间到达本身就是正常完成（Succeeded），绝非超时阻塞
            CompiledStepAdvanceCond::TimeoutDs { ds } => (elapsed >= ds, false),
            CompiledStepAdvanceCond::AdvantageCreated { timeout_ds } => {
                let adv_live = self.state.ball_in_frontcourt
                    && owner_slot_opt.is_some_and(|owner_slot| {
                        let belief = &self.player_harnesses[owner_slot].belief;
                        let sc_ds = self
                            .state
                            .shot_clock_ds
                            .unwrap_or(self.ruleset.clocks.full_shot_clock_ds);
                        let adv = crate::engine::l3_cognition::advantage::AdvantageState::compute(
                            belief,
                            &self.geom,
                            off_idx,
                            1 - off_idx,
                            rim_xy,
                            sc_ds,
                        );
                        adv.situation
                            == crate::engine::l3_cognition::advantage::CourtSituation::AdvantageLive
                    });
                (adv_live, elapsed >= timeout_ds.max(setup_eta_ds))
            }
        };

        // 提前实时阅读分支：当物理双人夹击、联防落位，或掩护已交锋且明确识别换防/沉退时，
        // 无需干耗到超时即可立刻切入反制分支。
        let mut early_branch: Option<(u8, crate::tactical_ir::BranchCondition)> = None;
        if !primary_event && !timed_out {
            for branch in branches
                .iter()
                .take(usize::from(branch_count))
                .flatten()
            {
                let urgent_match = match branch.when {
                    crate::tactical_ir::BranchCondition::DefenseBlitz => {
                        self.detect_physical_blitz(off_idx).is_some()
                    }
                    crate::tactical_ir::BranchCondition::DefenseZone => {
                        elapsed >= 2 && self.observe_zone_shell_from_belief(off_idx)
                    }
                    crate::tactical_ir::BranchCondition::DefenseSwitch => {
                        // 换防/提前换防常在掩护立定瞬间即完成对位交接而无刚体碰撞，立定或交锋即可平滑切换错位分支
                        is_screen_step
                            && (matched_screen_ready || matched_screen_contact || matched_screen_used)
                            && self.branch_condition_matches(off_idx, branch.when, false, true)
                    }
                    crate::tactical_ir::BranchCondition::DefenseDrop => {
                        // 沉退防守需持球人真正借掩护交锋/越过掩护面后再读沉退分支，避免仅立定尚未借掩护即提前跳步
                        let screen_engaged = matched_screen_contact
                            || matched_screen_used
                            || (matched_screen_ready && matched_cleared_plane);
                        is_screen_step
                            && screen_engaged
                            && self.branch_condition_matches(off_idx, branch.when, false, true)
                    }
                    crate::tactical_ir::BranchCondition::DeniedOrStall => false,
                };
                if urgent_match {
                    early_branch = Some((branch.next_step, branch.when));
                    break;
                }
            }
        }

        if primary_event || timed_out || early_branch.is_some() {
            let denied_or_stalled = !primary_event && timed_out && early_branch.is_none();
            let (next_phase, matched_branch_cond) = if let Some((ns, bc)) = early_branch {
                (ns, Some(bc))
            } else {
                let mut np = default_next;
                let mut matched: Option<crate::tactical_ir::BranchCondition> = None;
                for branch in branches
                    .iter()
                    .take(usize::from(branch_count))
                    .flatten()
                {
                    if self.branch_condition_matches(
                        off_idx,
                        branch.when,
                        denied_or_stalled,
                        is_screen_step,
                    ) {
                        np = branch.next_step;
                        matched = Some(branch.when);
                        break;
                    }
                }
                (np, matched)
            };
            let effective_next =
                if next_phase == crate::tactical_ir::ACTION_STEP_TERMINAL || next_phase >= step_count
                {
                    crate::tactical_ir::ACTION_STEP_TERMINAL
                } else {
                    next_phase
                };
            let is_advantage_window = matches!(
                advance_on,
                CompiledStepAdvanceCond::AdvantageCreated { .. }
            );
            let mut diag_if_needed: Option<(crate::engine::l3_cognition::BlockReason, u8)> = None;
            let mut is_blocked = denied_or_stalled
                || matches!(
                    matched_branch_cond,
                    Some(
                        crate::tactical_ir::BranchCondition::DefenseBlitz
                            | crate::tactical_ir::BranchCondition::DeniedOrStall
                    )
                );
            // 开放式阅读窗（AdvantageCreated）若未触发显式受阻支路，仅在物理诊断出真实防守破坏
            // （夹击/断传/弱侧Tag/换防/沉退）时记为 Blocked；常规阵地防住第一波后平稳流转下一拍视为正常完成。
            if denied_or_stalled && matched_branch_cond.is_none() && is_advantage_window {
                let diag = self.diagnose_step_block(off_idx, &step_copy, &context.role_bindings);
                if matches!(
                    diag.0,
                    crate::engine::l3_cognition::BlockReason::Stalled
                        | crate::engine::l3_cognition::BlockReason::None
                ) {
                    is_blocked = false;
                } else {
                    diag_if_needed = Some(diag);
                }
            }
            if is_blocked {
                let (mut reason, blocker) = diag_if_needed.unwrap_or_else(|| {
                    self.diagnose_step_block(off_idx, &step_copy, &context.role_bindings)
                });
                if let Some(bc) = matched_branch_cond {
                    reason = match bc {
                        crate::tactical_ir::BranchCondition::DefenseSwitch => {
                            crate::engine::l3_cognition::BlockReason::Switched
                        }
                        crate::tactical_ir::BranchCondition::DefenseDrop => {
                            crate::engine::l3_cognition::BlockReason::Dropped
                        }
                        crate::tactical_ir::BranchCondition::DefenseBlitz => {
                            crate::engine::l3_cognition::BlockReason::Blitzed
                        }
                        crate::tactical_ir::BranchCondition::DefenseZone => reason,
                        crate::tactical_ir::BranchCondition::DeniedOrStall => reason,
                    };
                }
                self.record_chain_transition(
                    off_idx,
                    context.action_id,
                    step_idx as u8,
                    crate::engine::l3_cognition::LinkStatus::Blocked,
                    reason,
                    blocker,
                    effective_next,
                    elapsed,
                );
            } else if let Some(bc) = matched_branch_cond {
                let cue_reason = match bc {
                    crate::tactical_ir::BranchCondition::DefenseSwitch => {
                        crate::engine::l3_cognition::BlockReason::Switched
                    }
                    crate::tactical_ir::BranchCondition::DefenseDrop => {
                        crate::engine::l3_cognition::BlockReason::Dropped
                    }
                    _ => crate::engine::l3_cognition::BlockReason::None,
                };
                self.record_chain_transition(
                    off_idx,
                    context.action_id,
                    step_idx as u8,
                    crate::engine::l3_cognition::LinkStatus::Branched,
                    cue_reason,
                    0xFF,
                    effective_next,
                    elapsed,
                );
            } else {
                self.record_chain_transition(
                    off_idx,
                    context.action_id,
                    step_idx as u8,
                    crate::engine::l3_cognition::LinkStatus::Succeeded,
                    crate::engine::l3_cognition::BlockReason::None,
                    0xFF,
                    effective_next,
                    elapsed,
                );
            }
            if effective_next == crate::tactical_ir::ACTION_STEP_TERMINAL {
                self.state.play_phase_idx[off_idx] = step_count;
                self.state.play_phase_elapsed_ds[off_idx] = 0;
                self.try_chain_next_action(off_idx, context.action_id, &context);
            } else {
                self.state.play_phase_idx[off_idx] = next_phase;
                self.state.play_phase_elapsed_ds[off_idx] = 0;
            }
        }
    }

    /// 从己方球队配置、场上阵容与当前防守方案派生**己方** `CoachIntent`（严格只读己方数据）。
    pub(in crate::engine) fn compute_own_coach_intent(&self, team_idx: usize) -> CoachIntent {
        let tactics = &self.teams[team_idx].tactics;
        let lineup = self.state.team_states[team_idx].active_lineup_slots;

        let mut three_sum = 0.0_f64;
        let mut active_count = 0.0_f64;
        for &r in &lineup {
            if r != ROSTER_IDX_NONE {
                let snap = &self.teams[team_idx].players[usize::from(r) % 15];
                three_sum += f64::from(snap.attributes[AttrIdx::ThreePoint]);
                active_count += 1.0;
            }
        }
        let avg_three = if active_count > 0.0 {
            three_sum / active_count
        } else {
            75.0
        };
        let base_spacing_bias = (0.40 + (avg_three - 60.0) / 80.0).clamp(0.30, 0.92) as f32;
        let tactical_situation = self.current_offensive_situation(
            team_idx,
            false,
            self.state.transition_window_ds[team_idx] > 0,
        );
        let tactical = self
            .tactical_context(team_idx, tactical_situation)
            .unwrap_or_default();
        let spacing_bias = self
            .tactical_catalog
            .as_ref()
            .and_then(|catalog| catalog.spacing(tactical.spacing_id))
            .map(|spacing| {
                (base_spacing_bias
                    + spacing.drift_gain * 0.04
                    + spacing.lift_gain * 0.02
                    + spacing.fill_behind_gain * 0.02)
                    .clamp(0.30, 0.92)
            })
            .unwrap_or(base_spacing_bias);

        let slot_roles = self.assign_lineup_roles(team_idx);
        let def_roles = self.assign_defensive_roles(team_idx);
        let preferred_handler_slot = slot_roles
            .iter()
            .position(|&role| role == OffensiveRole::PrimaryInitiator)
            .map_or_else(
                || self.preferred_handler_pos(team_idx, None) as u8,
                |slot| slot as u8,
            );
        let pace_bias = (f64::from(tactics.pace) / 100.0).clamp(0.25, 0.90) as f32;

        // 己方防守原则（仅读己方 defense_plans[team_idx]）
        let plan = &self.state.defense_plans[team_idx];
        let gameplan_idx = self
            .defenses
            .index_of(&plan.gameplan_id())
            .and_then(|i| u16::try_from(i).ok())
            .unwrap_or(u16::MAX);
        let gameplan = self.defenses.get_by_index(usize::from(gameplan_idx));
        let (base_shell, _) = gameplan
            .map(|gp| decode_legacy_base_scheme(gp.base_scheme))
            .unwrap_or((DefensiveShellStructure::ManToMan, PnrCoverageKind::Drop));
        // M65: 联防若在 L4 贝叶斯自适应评估中触发升级（如 zone_2_3 被三分打穿升级至 Ice），
        // 教练组动态撤下联防外壳切回 ManToMan 执行针对性挡拆覆盖；回退后自动恢复联防外壳。
        let shell_structure = if base_shell.is_zone() && plan.adaptive_coverage().escalated {
            DefensiveShellStructure::ManToMan
        } else {
            base_shell
        };
        let switch_max_height_diff_cm = gameplan
            .map(|gp| gp.switch_max_height_diff_cm as f32)
            .unwrap_or(15.0);
        let pre_switch_enabled = gameplan.is_some_and(|gp| gp.pre_switch_enabled);
        let pre_switch_trigger_radius_m = gameplan
            .map(|gp| gp.pre_switch_trigger_radius_m as f32)
            .unwrap_or(2.2);
        let scram_switch_enabled = gameplan.is_some_and(|gp| gp.scram_switch_enabled);
        let peel_switch_enabled = gameplan.is_some_and(|gp| gp.peel_switch_enabled);
        let (pnr_drop_bias, pnr_switch_bias, pnr_blitz_bias) =
            match self.audit_defensive_coverage(team_idx) {
                PnrCoverageKind::Switch => (0.12_f32, 0.76_f32, 0.12_f32),
                PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover => {
                    (0.12_f32, 0.18_f32, 0.70_f32)
                }
                PnrCoverageKind::Ice => (0.58_f32, 0.18_f32, 0.24_f32),
                PnrCoverageKind::Drop => (0.72_f32, 0.18_f32, 0.10_f32),
            };
        let (rim_protect_priority, perimeter_pressure, help_aggressiveness) =
            if let Some(gp) = gameplan {
                let shrink = (f64::from(gp.help_shrink_level) / 100.0).clamp(0.0, 1.0);
                let help = (0.35 + shrink * 0.50).clamp(0.25, 0.90) as f32;
                let rim = (0.45 + shrink * 0.42).clamp(0.25, 0.92) as f32;
                let press = (0.76 - shrink * 0.36).clamp(0.25, 0.92) as f32;
                (rim, press, help)
            } else {
                (0.60, 0.55, 0.55)
            };
        let opp_idx = 1 - team_idx;
        let my_score = i32::from(self.state.team_states[team_idx].score_on_court);
        let opp_score = i32::from(self.state.team_states[opp_idx].score_on_court);
        let trailing_pts = opp_score - my_score;
        let clutch_fcp_trigger = self.teams[team_idx].tactics.full_court_press_clutch
            && self.state.quarter >= 4
            && self.state.game_clock_ds <= 1800
            && (4..=14).contains(&trailing_pts);
        let three_quarter_press_trigger = !shell_structure.is_zone()
            && (perimeter_pressure >= 0.60 || pnr_blitz_bias >= 0.60)
            && self.state.quarter >= 4
            && self.state.game_clock_ds <= 3000
            && (3..=12).contains(&trailing_pts);
        let press_override = self.action_ledgers[team_idx].press_override;
        let ball_pressure_zone = match press_override {
            PressOverride::ForceOff => BallPressureZone::HalfCourt,
            PressOverride::ForceOn => BallPressureZone::FullCourtPress,
            PressOverride::Auto => {
                if self.state.full_court_press[team_idx] || clutch_fcp_trigger {
                    BallPressureZone::FullCourtPress
                } else if three_quarter_press_trigger {
                    BallPressureZone::ThreeQuarter
                } else {
                    BallPressureZone::HalfCourt
                }
            }
        };
        let press_scheme = if base_shell.is_zone() {
            PressScheme::Zone221
        } else if pnr_blitz_bias >= 0.60 {
            PressScheme::Diamond1211
        } else {
            PressScheme::FullCourtMan
        };
        let zone_roles = self.assign_zone_roles(team_idx);

        let is_clutch = self.state.quarter >= 4 && self.state.game_clock_ds <= 1800;
        let star_usage_bias = if is_clutch { 0.72 } else { 0.50 };
        let action_screen_bias = self
            .tactical_catalog
            .as_ref()
            .and_then(|catalog| catalog.action(tactical.action_id))
            .and_then(|action| {
                let idx = usize::from(self.state.play_phase_idx[team_idx])
                    .min(usize::from(action.step_count).saturating_sub(1));
                action.steps.get(idx)?.as_ref()
            })
            .map(|step| {
                step.primitives
                    .iter()
                    .flatten()
                    .map(|primitive| match primitive {
                        CompiledCoopPrimitive::BallScreen { .. } => 0.36_f32,
                        CompiledCoopPrimitive::Dho { .. } => 0.28_f32,
                        CompiledCoopPrimitive::OffBallScreen { .. } => 0.26_f32,
                        CompiledCoopPrimitive::GhostSlip { .. } => 0.18_f32,
                        CompiledCoopPrimitive::PostSeal { .. } => 0.10_f32,
                        CompiledCoopPrimitive::InboundClear { .. } => 0.0_f32,
                    })
                    .sum::<f32>()
            });
        let screen_bias = action_screen_bias.map_or(0.72, |bias| (0.42 + bias).clamp(0.0, 0.95));

        CoachIntent {
            tactical,
            slot_roles,
            def_roles,
            spacing_bias,
            screen_bias,
            pace_bias,
            star_usage_bias,
            paint_attack_bias: (1.0 - spacing_bias * 0.4).clamp(0.35, 0.80),
            preferred_handler_slot,
            rim_protect_priority,
            pnr_drop_bias,
            pnr_switch_bias,
            pnr_blitz_bias,
            perimeter_pressure,
            help_aggressiveness,
            gameplan_idx,
            shell_structure,
            ball_pressure_zone,
            switch_max_height_diff_cm,
            pre_switch_enabled,
            pre_switch_trigger_radius_m,
            scram_switch_enabled,
            peel_switch_enabled,
            zone_roles,
            press_scheme,
        }
    }

    pub(in crate::engine) fn refresh_coach_intents(&mut self) {
        self.coach_intents[0] = self.compute_own_coach_intent(0);
        self.coach_intents[1] = self.compute_own_coach_intent(1);
    }

    fn assign_matchup_pair(matchups: &mut [u8; 5], defender: usize, attacker: usize) {
        if let Some(previous) = matchups
            .iter()
            .position(|&slot| usize::from(slot) == attacker)
        {
            matchups.swap(previous, defender);
        }
    }

    pub(in crate::engine) fn assign_team_matchups_for_defense(&mut self, def_idx: usize) {
        let off_idx = 1 - def_idx;
        let defenders = self.state.team_states[def_idx].active_lineup_slots;
        let attackers = self.state.team_states[off_idx].active_lineup_slots;
        let lock = self.state.defense_plans[def_idx].manual_matchup_lock();
        let locked_def = defenders
            .iter()
            .position(|&r| r != ROSTER_IDX_NONE && r == lock[0]);
        let locked_off = attackers
            .iter()
            .position(|&r| r != ROSTER_IDX_NONE && r == lock[1]);
        let mut def_snaps: [Option<&hoops_spec::CompiledPlayerSnapshot>; 5] = [None; 5];
        for (slot, &r) in defenders.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                def_snaps[slot] = Some(&self.teams[def_idx].players[usize::from(r) % 15]);
            }
        }
        let mut off_snaps: [Option<&hoops_spec::CompiledPlayerSnapshot>; 5] = [None; 5];
        for (slot, &r) in attackers.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                off_snaps[slot] = Some(&self.teams[off_idx].players[usize::from(r) % 15]);
            }
        }
        let gp_opt = self
            .defenses
            .get(&self.state.defense_plans[def_idx].gameplan_id());
        let mut matchups = assign_initial_defensive_matchups(gp_opt, &off_snaps, &def_snaps);
        if let (Some(d), Some(o)) = (locked_def, locked_off) {
            Self::assign_matchup_pair(&mut matchups, d, o);
        }
        // 非 5v5 沙箱场景下确保活跃防守槽位始终对位活跃进攻槽位，不盯防 ROSTER_IDX_NONE；
        // 5v5 时所有 attackers 均非空，此段完全无副作用。
        let mut active_off = [0u8; 5];
        let mut active_off_len = 0usize;
        for (o_pos, &r) in attackers.iter().enumerate() {
            if r != ROSTER_IDX_NONE {
                active_off[active_off_len] = o_pos as u8;
                active_off_len += 1;
            }
        }
        if active_off_len > 0 && active_off_len < 5 {
            let mut assigned_off = [false; 5];
            for (d_pos, &def_r) in defenders.iter().enumerate() {
                if def_r == ROSTER_IDX_NONE {
                    continue;
                }
                let o_pos = usize::from(matchups[d_pos]);
                if o_pos < 5 && attackers[o_pos] != ROSTER_IDX_NONE {
                    assigned_off[o_pos] = true;
                }
            }
            let mut rr_cursor = 0usize;
            for (d_pos, &def_r) in defenders.iter().enumerate() {
                if def_r == ROSTER_IDX_NONE {
                    continue;
                }
                let o_pos = usize::from(matchups[d_pos]);
                if o_pos >= 5 || attackers[o_pos] == ROSTER_IDX_NONE {
                    let chosen = active_off[..active_off_len]
                        .iter()
                        .copied()
                        .find(|&cand| !assigned_off[usize::from(cand)])
                        .unwrap_or_else(|| {
                            let c = active_off[rr_cursor % active_off_len];
                            rr_cursor += 1;
                            c
                        });
                    matchups[d_pos] = chosen;
                    assigned_off[usize::from(chosen)] = true;
                }
            }
        }
        self.state.defense_plans[def_idx].set_matchups(matchups);
    }

    /// 执行 `SetDefensiveGameplan` 教练指令的四个补丁字段
    pub(in crate::engine) fn apply_defensive_gameplan_patch(
        &mut self,
        team_idx: usize,
        gameplan_id: PatchField<GameplanId>,
        protect_targets: PatchField<InlinePlayerList<5>>,
        pnr_rule_override: PatchField<PnrRuleId>,
        matchup_override: PatchField<(u8, u8)>,
    ) {
        let plan = &mut self.state.defense_plans[team_idx];
        if let PatchField::Set(id) = gameplan_id {
            if plan.gameplan_id() != id {
                plan.set_gameplan_id(id);
                plan.set_adaptive_coverage(crate::AdaptiveCoverageState::default());
            }
        }
        match protect_targets {
            PatchField::Clear => plan.set_protect_targets(InlinePlayerList::default()),
            PatchField::Set(l) => plan.set_protect_targets(l),
            PatchField::Keep => {}
        }
        match pnr_rule_override {
            PatchField::Clear => plan.set_pnr_rule_override(None),
            PatchField::Set(id) => plan.set_pnr_rule_override(Some(id)),
            PatchField::Keep => {}
        }
        match matchup_override {
            PatchField::Set((defender, attacker)) => {
                let defenders = self.state.team_states[team_idx].active_lineup_slots;
                let attackers = self.state.team_states[1 - team_idx].active_lineup_slots;
                let d = defenders
                    .iter()
                    .position(|&r| r == defender && r != ROSTER_IDX_NONE);
                let o = attackers
                    .iter()
                    .position(|&r| r == attacker && r != ROSTER_IDX_NONE);
                if let (Some(d), Some(o)) = (d, o) {
                    Self::assign_matchup_pair(plan.matchups_mut(), d, o);
                    plan.set_manual_matchup_lock([defender, attacker]);
                }
            }
            PatchField::Clear => {
                plan.set_manual_matchup_lock([ROSTER_IDX_NONE; 2]);
                self.assign_team_matchups_for_defense(team_idx);
            }
            PatchField::Keep => {}
        }
        self.coach_intents[team_idx] = self.compute_own_coach_intent(team_idx);
    }

    /// 审计用：当前生效的 PnR 掩护防守覆盖
    pub(in crate::engine) fn audit_defensive_coverage(&self, defense: usize) -> PnrCoverageKind {
        let plan = &self.state.defense_plans[defense];
        let gameplan = self.defenses.get(&plan.gameplan_id());
        // 与 tactics::resolve_pnr_coverage 严格统一三层优先级：override > adaptive > base_scheme
        if let (Some(gameplan), Some(rule_id)) = (gameplan, plan.pnr_rule_override()) {
            if let Some(rule) = gameplan
                .pnr_rules
                .iter()
                .find(|rule| rule.rule_id == rule_id)
            {
                return rule.coverage;
            }
        }
        let adaptive = plan.adaptive_coverage();
        if adaptive.escalated {
            return adaptive.active_coverage;
        }
        match gameplan.map(|gameplan| gameplan.base_scheme) {
            Some(base) => decode_legacy_base_scheme(base).1,
            None => PnrCoverageKind::Drop,
        }
    }

    /// 实时 0-alloc 挡拆条件规则求值器（仅防守方 `def_idx` 调用，严格复用 `tactics::resolve_pnr_coverage`）。
    /// 返回 `(resolved_coverage, on_ball_action, help_rule)`：
    /// `on_ball_action`: 0=Under, 1=Over, 2=Switch。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn resolve_live_pnr_coverage(
        &self,
        def_idx: usize,
        off_idx: usize,
        handler_roster: u8,
        screener_roster: u8,
        handler_def_roster: u8,
        screener_def_roster: u8,
    ) -> (PnrCoverageKind, u8, u8) {
        let gp_idx = usize::from(self.coach_intents[def_idx].gameplan_idx);
        let Some(gp) = self.defenses.get_by_index(gp_idx) else {
            let cov = self.audit_defensive_coverage(def_idx);
            let act = match cov {
                PnrCoverageKind::Switch => 2,
                PnrCoverageKind::Drop => 0,
                _ => 1,
            };
            return (cov, act, 0);
        };
        let handler_snap = &self.teams[off_idx].players[usize::from(handler_roster) % 15];
        let screener_snap = &self.teams[off_idx].players[usize::from(screener_roster) % 15];
        let handler_def_snap = &self.teams[def_idx].players[usize::from(handler_def_roster) % 15];
        let screener_def_snap = &self.teams[def_idx].players[usize::from(screener_def_roster) % 15];
        let diff_a = (screener_snap.physical.height_cm - handler_def_snap.physical.height_cm).abs();
        let diff_b = (handler_snap.physical.height_cm - screener_def_snap.physical.height_cm).abs();
        let matchup_height_diff_cm = diff_a.max(diff_b);
        let def_score = i32::from(self.state.team_states[def_idx].score_on_court);
        let off_score = i32::from(self.state.team_states[off_idx].score_on_court);
        let def_fouls = f64::from(
            self.state.players[usize::from(handler_def_roster)]
                .personal_fouls
                .max(self.state.players[usize::from(screener_def_roster)].personal_fouls),
        );
        let ctx = crate::tactics::PnrEvalContext {
            handler: handler_snap,
            screener: screener_snap,
            screener_def: screener_def_snap,
            matchup_height_diff_cm,
            shot_clock_ds: f64::from(self.state.shot_clock_ds.unwrap_or(240)),
            game_clock_ds: f64::from(self.state.game_clock_ds),
            score_diff: f64::from(def_score - off_score),
            defender_fouls: def_fouls,
        };
        let plan = &self.state.defense_plans[def_idx];
        let adaptive = plan.adaptive_coverage();
        let (cov, rule_idx) =
            crate::tactics::resolve_pnr_coverage(gp, plan.pnr_rule_override(), &adaptive, &ctx);
        if let Some(rule) = gp.pnr_rules.get(usize::from(rule_idx)) {
            (rule.coverage, rule.on_ball_action, rule.help_rule)
        } else if adaptive.escalated {
            let act = match cov {
                PnrCoverageKind::Switch => 2,
                PnrCoverageKind::Drop => 0,
                _ => 1,
            };
            (cov, act, 1)
        } else {
            let (_, default_cov) = decode_legacy_base_scheme(gp.base_scheme);
            let act = match default_cov {
                PnrCoverageKind::Switch => 2,
                PnrCoverageKind::Drop => 0,
                _ => 1,
            };
            (default_cov, act, 0)
        }
    }

    pub(in crate::engine) fn active_defense_gameplan(
        &self,
        team_idx: usize,
    ) -> Option<&CompiledDefenseGameplan> {
        self.defenses
            .get(&self.state.defense_plans.get(team_idx)?.gameplan_id())
    }

    /// M65: 防守回合结束 L4 贝叶斯收缩自适应闭环。
    /// 仅读取己方防守计划 `defense_plans[def_idx]` 与公开球探属性（对方在场球员三分能力），
    /// 严禁读取对方战术意图；当自适应覆盖状态发生升级或回退时立即刷新己方 `CoachIntent`。
    pub(in crate::engine) fn record_defense_possession_outcome(
        &mut self,
        def_idx: usize,
        off_idx: usize,
        points_allowed: u8,
    ) {
        if def_idx >= 2 || off_idx >= 2 || def_idx == off_idx {
            return;
        }
        let gp_idx = usize::from(self.coach_intents[def_idx].gameplan_idx);
        let Some(gp) = self.defenses.get_by_index(gp_idx) else {
            return;
        };
        if gp.adaptation_triggers.is_empty() {
            return;
        }
        // M65.1: 按 possession_id 严格幂等去重，避免同一防守回合内盖帽/犯规/篮板/出界多次重复计账
        let poss_id = self.state.possession_id;
        if poss_id != u32::MAX
            && self.action_ledgers[def_idx].last_adaptation_possession_id == poss_id
        {
            return;
        }
        self.action_ledgers[def_idx].last_adaptation_possession_id = poss_id;

        let mut adaptive = self.state.defense_plans[def_idx].adaptive_coverage();
        // 初始未演化状态且当前 active_coverage 不匹配任何 trigger.watch_coverage 时，按己方 gameplan
        // 基础掩护覆盖初始化，避免 switch_all/blitz_heavy 因默认 Drop 失灵，同时不覆盖 cooldown=0 的回退态。
        if !adaptive.escalated
            && adaptive.n_possessions == 0
            && adaptive.observed_points == 0
            && adaptive.cooldown_remaining == 0
            && !gp
                .adaptation_triggers
                .iter()
                .any(|t| t.watch_coverage == adaptive.active_coverage)
        {
            adaptive.active_coverage = decode_legacy_base_scheme(gp.base_scheme).1;
        }

        // 公开球探信息：优先读取当前激活触发器的 threat_absent_three_point_lt 评估对方在场阵容三分威胁
        let threat_lt = gp
            .adaptation_triggers
            .iter()
            .find(|t| {
                if adaptive.escalated {
                    t.escalate_to_coverage == adaptive.active_coverage
                } else {
                    t.watch_coverage == adaptive.active_coverage
                }
            })
            .map(|t| t.threat_absent_three_point_lt)
            .unwrap_or_else(|| {
                gp.adaptation_triggers
                    .iter()
                    .map(|t| t.threat_absent_three_point_lt)
                    .min()
                    .unwrap_or(65)
            });
        let off_has_three_threat = self.state.team_states[off_idx]
            .active_lineup_slots
            .iter()
            .any(|&r| {
                r != ROSTER_IDX_NONE
                    && self.teams[off_idx].players[usize::from(r) % 15].attributes
                        [AttrIdx::ThreePoint]
                        >= threat_lt
            });
        let prev_escalated = adaptive.escalated;
        let prev_coverage = adaptive.active_coverage;

        crate::tactics::update_adaptive_coverage(
            &mut adaptive,
            gp,
            points_allowed,
            off_has_three_threat,
        );
        self.state.defense_plans[def_idx].set_adaptive_coverage(adaptive);

        if adaptive.escalated != prev_escalated || adaptive.active_coverage != prev_coverage {
            self.coach_intents[def_idx] = self.compute_own_coach_intent(def_idx);
        }
    }

    /// M65.1: 事件级消费 `pre_switch_committed`，写入当次 `PnrAuditEvent` 后立即清零，
    /// 避免同一回合早期的预换防污染后续无关挡拆的审计记录。
    pub(in crate::engine) fn consume_pre_switch_triggered(&mut self, def_idx: usize) -> bool {
        let mut triggered = false;
        let base = def_idx * 5;
        for p in 0..5 {
            if self.player_harnesses[base + p].pre_switch_committed {
                triggered = true;
                self.player_harnesses[base + p].pre_switch_committed = false;
            }
        }
        triggered
    }

    pub(in crate::engine) fn inbound_spot_targets(
        &self,
        inb: &InboundContext,
        attack_dir: f64,
    ) -> ((f64, f64), (f64, f64)) {
        let side_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m + 0.45),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m + 0.45,
        };
        let side_in_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m - 2.3),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m - 2.3,
        };
        let end_y = if inb.post_made_fg || inb.post_made_last_ft {
            2.3
        } else {
            -2.3
        };
        match inb.spot {
            InboundSpot::BackcourtEndline => (
                (-attack_dir * (self.geom.half_length_m + 0.45), end_y),
                (-attack_dir * (self.geom.half_length_m - 2.9), end_y * 0.35),
            ),
            InboundSpot::CenterLineExtendedOppositeTable => {
                ((0.0, side_y), (attack_dir * 1.4, side_in_y))
            }
            InboundSpot::FrontcourtSideline28ft => {
                let ix = attack_dir * (self.geom.half_length_m - 8.5344);
                ((ix, side_y), (ix + attack_dir * 1.1, side_in_y))
            }
            InboundSpot::FibaFrontcourtThrowInLine => {
                let ix = attack_dir * (self.geom.half_length_m - 8.325);
                ((ix, side_y), (ix + attack_dir * 1.0, side_in_y))
            }
            InboundSpot::FreeThrowLineExtended => {
                let ix = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m);
                ((ix, side_y), (ix + attack_dir * 1.4, side_in_y))
            }
            InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot => {
                if self.state.oob_is_endline {
                    let sign_x = if self.state.oob_spot_xy[0] >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    let mut iy = self.state.oob_spot_xy[1]
                        .clamp(-self.geom.half_width_m + 1.0, self.geom.half_width_m - 1.0);
                    if libm::fabs(iy) < 1.5 {
                        iy = if iy >= 0.0 { 1.8 } else { -1.8 };
                    }
                    let rx = sign_x * (self.geom.half_length_m - 2.4);
                    (
                        (sign_x * (self.geom.half_length_m + 0.45), iy),
                        (rx, iy * 0.65),
                    )
                } else {
                    let ix = self.state.oob_spot_xy[0].clamp(
                        -self.geom.half_length_m + 1.2,
                        self.geom.half_length_m - 1.2,
                    );
                    let receiver_x = if ix * attack_dir >= 0.0 {
                        ix + attack_dir * 1.0
                    } else {
                        ix - attack_dir * 1.0
                    };
                    ((ix, side_y), (receiver_x, side_in_y))
                }
            }
        }
    }

    pub(in crate::engine) fn preferred_handler_pos(
        &self,
        team: usize,
        excluded: Option<usize>,
    ) -> usize {
        let lineup = &self.state.team_states[team].active_lineup_slots;
        let eligible = |slot: usize| Some(slot) != excluded && lineup[slot] != ROSTER_IDX_NONE;
        for &rank in self.teams[team].tactics.primary_handlers.as_slice() {
            let roster_idx = team * 15 + usize::from(rank);
            if let Some(slot) =
                (0..5).find(|&slot| eligible(slot) && usize::from(lineup[slot]) == roster_idx)
            {
                return slot;
            }
        }
        (0..5).find(|&slot| eligible(slot)).unwrap_or(0)
    }

    /// 轻量级新进攻回合初始化：刷新己方 `CoachIntent`，重置回合瞬态意图，保留跨回合 `GameMemory`。
    pub(in crate::engine) fn start_offensive_possession(
        &mut self,
        off_idx: usize,
        is_ato_inbound: bool,
        live_transition: bool,
    ) {
        self.state.play_phase_idx[off_idx] = 0;
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Forming;
        self.state.transition_lanes = None;
        self.state.transition_window_ds[off_idx] = if live_transition {
            crate::engine::LIVE_TRANSITION_WINDOW_DS
        } else {
            0
        };
        self.advance_play_pool_for_possession(off_idx, is_ato_inbound, live_transition);
        self.refresh_coach_intents();
        // 仅当挂载了外部自定义 DecisionProvider 时触发 PlayCall 钩子（默认路径 0 堆分配）。
        // 候选动作完全来自当前编译战术目录与情境权重，不在代码中硬编码 play concept。
        let side = Self::policy_side(off_idx);
        if self.decision_router.has_custom_provider_for_actor(
            side,
            None,
            crate::decision::DecisionKind::PlayCall,
        ) && self.decision_router.should_invoke_for_actor(
            side,
            None,
            crate::decision::DecisionKind::PlayCall,
        ) {
            let situation =
                self.current_offensive_situation(off_idx, is_ato_inbound, live_transition);
            let weights = self.compute_dynamic_action_weights(off_idx, situation);
            let legal: Vec<_> = self
                .tactical_catalog
                .as_ref()
                .map(|catalog| {
                    catalog
                        .actions
                        .iter()
                        .filter_map(|action| {
                            let score = weights
                                .get(usize::from(action.action_id))
                                .copied()
                                .unwrap_or(0.0);
                            if score <= 0.0 {
                                return None;
                            }
                            Some(crate::decision::LegalAction {
                                id: action.name.as_str().to_owned(),
                                label: action.name.as_str().to_owned(),
                                description: format!("situation={situation:?}"),
                                code_score: Some(score),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !legal.is_empty() {
                let mut ctx = std::collections::BTreeMap::new();
                ctx.insert("quarter".to_string(), self.state.quarter.to_string());
                ctx.insert(
                    "game_clock_ds".to_string(),
                    self.state.game_clock_ds.to_string(),
                );
                ctx.insert(
                    "possession_id".to_string(),
                    self.state.possession_id.to_string(),
                );
                ctx.insert(
                    "score_diff".to_string(),
                    (i32::from(self.state.team_states[off_idx].score_on_court)
                        - i32::from(self.state.team_states[1 - off_idx].score_on_court))
                    .to_string(),
                );
                let mut rng_state: u64 = self.seed
                    ^ (u64::from(self.state.sim_tick) << 32)
                    ^ (u64::from(self.state.possession_id) << 8)
                    ^ (off_idx as u64 + 1);
                let mut rng = move || {
                    rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                    let mut z = rng_state;
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    ((z ^ (z >> 31)) >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
                };
                if let Some(choice) = self.invoke_decision(
                    off_idx,
                    crate::decision::DecisionKind::PlayCall,
                    None,
                    "Choose offensive action for this possession.",
                    legal,
                    ctx,
                    &mut rng,
                ) {
                    let chosen = PlayId::new(&choice).ok().and_then(|name| {
                        self.tactical_catalog
                            .as_ref()
                            .and_then(|catalog| catalog.action_by_name(name))
                            .map(|action| action.action_id)
                    });
                    if let Some(action_id) = chosen {
                        if let Some(name) = self
                            .tactical_catalog
                            .as_ref()
                            .and_then(|catalog| catalog.action(action_id))
                            .map(|action| action.name)
                        {
                            self.state.active_play_id[off_idx] = name;
                        }
                        self.action_ledgers[off_idx].last_action = action_id;
                        self.coach_intents[off_idx] = self.compute_own_coach_intent(off_idx);
                    }
                }
            }
        }
        let def_idx = 1 - off_idx;
        let def_side = Self::policy_side(def_idx);
        if self.decision_router.has_custom_provider_for_actor(
            def_side,
            None,
            crate::decision::DecisionKind::DefenseScheme,
        ) && self.decision_router.should_invoke_for_actor(
            def_side,
            None,
            crate::decision::DecisionKind::DefenseScheme,
        ) {
            let legal = vec![
                crate::decision::LegalAction {
                    id: "def_drop".to_string(),
                    label: "Drop Protection".to_string(),
                    description: "Prioritize rim protection and drop coverage".to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "def_switch".to_string(),
                    label: "Switch Everything".to_string(),
                    description: "Prioritize switching ball screens".to_string(),
                    code_score: Some(0.95),
                },
                crate::decision::LegalAction {
                    id: "def_pressure".to_string(),
                    label: "Perimeter Pressure".to_string(),
                    description: "Increase perimeter pressure and stunt/recover".to_string(),
                    code_score: Some(0.92),
                },
            ];
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("quarter".to_string(), self.state.quarter.to_string());
            ctx.insert(
                "game_clock_ds".to_string(),
                self.state.game_clock_ds.to_string(),
            );
            ctx.insert(
                "possession_id".to_string(),
                self.state.possession_id.to_string(),
            );
            ctx.insert(
                "score_diff".to_string(),
                (i32::from(self.state.team_states[def_idx].score_on_court)
                    - i32::from(self.state.team_states[1 - def_idx].score_on_court))
                .to_string(),
            );
            let mut rng_state: u64 = self.seed
                ^ (u64::from(self.state.sim_tick) << 32)
                ^ (u64::from(self.state.possession_id) << 8)
                ^ (def_idx as u64 + 1);
            let mut rng = move || {
                rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = rng_state;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
            };
            if let Some(choice) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::DefenseScheme,
                None,
                "Choose defensive CoachIntent emphasis for this possession.",
                legal,
                ctx,
                &mut rng,
            ) {
                let dci = &mut self.coach_intents[def_idx];
                match choice.as_str() {
                    "def_switch" => {
                        dci.pnr_switch_bias = (dci.pnr_switch_bias + 0.25).min(0.95);
                    }
                    "def_pressure" => {
                        dci.perimeter_pressure = (dci.perimeter_pressure + 0.18).min(0.95);
                    }
                    _ => {
                        dci.pnr_drop_bias = (dci.pnr_drop_bias + 0.15).min(0.95);
                    }
                }
            }
        }
        self.reset_harnesses_for_new_possession();
    }
}

pub const ATO_SELECTION_MAX_SHOT_CLOCK_DS: u16 = 80;

pub fn ato_window_is_open(shot_clock_ds: u16, is_ato_inbound: bool) -> bool {
    is_ato_inbound || shot_clock_ds <= ATO_SELECTION_MAX_SHOT_CLOCK_DS
}

#[allow(clippy::too_many_arguments)]
pub fn select_pass_kind(
    is_dho: bool,
    is_fake_dho_keep: bool,
    lane_risk: f64,
    dist_m: f64,
    target_rim_dist_m: f64,
    is_outlet: bool,
    _passer_rim_dist_m: f64,
) -> u8 {
    if is_dho && !is_fake_dho_keep && dist_m <= 2.4 {
        return crate::physics::pass::HANDOFF;
    }
    if is_outlet && dist_m >= 9.0 {
        return crate::physics::pass::OUTLET;
    }
    if lane_risk >= 0.45 && dist_m >= 6.5 {
        return crate::physics::pass::LOB;
    }
    if lane_risk >= 0.30 && target_rim_dist_m <= 4.0 && dist_m <= 6.5 {
        return crate::physics::pass::BOUNCE;
    }
    crate::physics::pass::CHEST
}

#[cfg(test)]
mod m60_coach_intent_tests {
    #[test]
    fn test_m60_help_shrink_level_is_normalized_and_not_saturated() {
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.help_shrink_level = 42;
        }
        engine.refresh_coach_intents();
        let low = engine.coach_intents[1];

        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.help_shrink_level = 80;
        }
        engine.refresh_coach_intents();
        let high = engine.coach_intents[1];

        assert!(
            high.help_aggressiveness > low.help_aggressiveness + 0.12,
            "help_shrink_level 42 -> 80 must materially increase help_aggressiveness: low={} high={}",
            low.help_aggressiveness,
            high.help_aggressiveness
        );
        assert!(
            high.rim_protect_priority > low.rim_protect_priority + 0.10,
            "help_shrink_level 42 -> 80 must materially increase rim_protect_priority: low={} high={}",
            low.rim_protect_priority,
            high.rim_protect_priority
        );
        assert!(
            high.perimeter_pressure < low.perimeter_pressure - 0.10,
            "help_shrink_level 42 -> 80 must materially reduce perimeter_pressure: low={} high={}",
            low.perimeter_pressure,
            high.perimeter_pressure
        );
    }

    #[test]
    fn test_m61_orthogonal_base_scheme_mapping_and_live_pnr_rule_eval() {
        use crate::engine::l4_coach::coach_intent::{
            decode_legacy_base_scheme, DefensiveShellStructure,
        };
        use crate::enums::PnrCoverageKind;
        assert_eq!(
            decode_legacy_base_scheme(0),
            (DefensiveShellStructure::ManToMan, PnrCoverageKind::Drop)
        );
        assert_eq!(
            decode_legacy_base_scheme(1),
            (DefensiveShellStructure::ManToMan, PnrCoverageKind::Switch)
        );
        assert_eq!(
            decode_legacy_base_scheme(2),
            (DefensiveShellStructure::ManToMan, PnrCoverageKind::Blitz)
        );
        assert_eq!(
            decode_legacy_base_scheme(3),
            (DefensiveShellStructure::Zone23, PnrCoverageKind::Drop)
        );

        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        engine.refresh_coach_intents();
        assert_ne!(engine.coach_intents[1].gameplan_idx, u16::MAX);

        // Mutate first pnr_rule coverage and verify resolve_live_pnr_coverage responds immediately
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        let h_r = engine.state.team_states[0].active_lineup_slots[0];
        let s_r = engine.state.team_states[0].active_lineup_slots[4];
        let hd_r = engine.state.team_states[1].active_lineup_slots[0];
        let sd_r = engine.state.team_states[1].active_lineup_slots[4];
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            if let Some(first_rule) = gp.pnr_rules.first_mut() {
                first_rule.predicates.clear();
                first_rule.coverage = PnrCoverageKind::Blitz;
                first_rule.on_ball_action = 1;
            }
        }
        let (cov1, act1, _) = engine.resolve_live_pnr_coverage(1, 0, h_r, s_r, hd_r, sd_r);
        assert_eq!(cov1, PnrCoverageKind::Blitz);
        assert_eq!(act1, 1);

        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            if let Some(first_rule) = gp.pnr_rules.first_mut() {
                first_rule.coverage = PnrCoverageKind::Ice;
                first_rule.on_ball_action = 0;
            }
        }
        let (cov2, act2, _) = engine.resolve_live_pnr_coverage(1, 0, h_r, s_r, hd_r, sd_r);
        assert_eq!(cov2, PnrCoverageKind::Ice);
        assert_eq!(act2, 0);

        // COI1 TLV round-trip preserves all M61 fields
        let mut buf = Vec::new();
        crate::engine::l3_cognition::harness::write_coi1_tlv(&engine.coach_intents, &mut buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&buf);
        let decoded = crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r)
            .unwrap()
            .unwrap();
        assert_eq!(decoded, engine.coach_intents);
    }

    #[test]
    fn test_m65_adaptive_coverage_escalates_and_reverts_on_possession_outcomes() {
        use crate::enums::PnrCoverageKind;
        use hoops_spec::CompiledAdaptationTrigger;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.base_scheme = 1; // Switch
            gp.adaptation_triggers = vec![CompiledAdaptationTrigger {
                watch_coverage: PnrCoverageKind::Switch,
                min_possessions: 5,
                prior_weight: 4.0,
                prior_ppp: 1.05,
                escalate_ppp_threshold: 1.20,
                deescalate_ppp_threshold: 0.95,
                revert_if_escalated_ppp_exceeds: 1.32,
                revert_min_possessions: 5,
                deescalate_min_possessions: 5,
                threat_absent_three_point_lt: 60,
                cooldown_possessions: 3,
                escalate_to_coverage: PnrCoverageKind::Blitz,
            }];
        }
        engine.state.defense_plans[1]
            .set_adaptive_coverage(crate::AdaptiveCoverageState::default());
        engine.refresh_coach_intents();
        assert_eq!(engine.audit_defensive_coverage(1), PnrCoverageKind::Switch);

        // 连续失 3 分触发贝叶斯收缩升级：Switch -> Blitz（每个模拟回合递增 possession_id）
        for i in 1u32..=20 {
            engine.state.possession_id = i;
            engine.record_defense_possession_outcome(1, 0, 3);
            if engine.state.defense_plans[1].adaptive_coverage().escalated {
                break;
            }
        }
        let escalated_state = engine.state.defense_plans[1].adaptive_coverage();
        assert!(
            escalated_state.escalated,
            "switch_all must escalate after sustained high PPP allowed"
        );
        assert_eq!(escalated_state.active_coverage, PnrCoverageKind::Blitz);
        assert_eq!(engine.audit_defensive_coverage(1), PnrCoverageKind::Blitz);
        assert!(
            engine.coach_intents[1].pnr_blitz_bias >= 0.65,
            "coach_intent must refresh immediately on escalation"
        );

        // 冷却后连续 0 分守住触发冷静回退：Blitz -> Switch
        for i in 101u32..=130 {
            engine.state.possession_id = i;
            engine.record_defense_possession_outcome(1, 0, 0);
            if !engine.state.defense_plans[1].adaptive_coverage().escalated {
                break;
            }
        }
        let reverted_state = engine.state.defense_plans[1].adaptive_coverage();
        assert!(
            !reverted_state.escalated,
            "escalated defense must de-escalate after sustained stops"
        );
        assert_eq!(reverted_state.active_coverage, PnrCoverageKind::Switch);
        assert_eq!(engine.audit_defensive_coverage(1), PnrCoverageKind::Switch);
    }

    #[test]
    fn test_m65_zone_2_3_escalates_out_of_zone_into_man_to_man_ice() {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;
        use crate::enums::PnrCoverageKind;
        use hoops_spec::CompiledAdaptationTrigger;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.base_scheme = 3; // Zone23 + Drop
            gp.adaptation_triggers = vec![CompiledAdaptationTrigger {
                watch_coverage: PnrCoverageKind::Drop,
                min_possessions: 5,
                prior_weight: 4.0,
                prior_ppp: 1.05,
                escalate_ppp_threshold: 1.16,
                deescalate_ppp_threshold: 0.94,
                revert_if_escalated_ppp_exceeds: 1.28,
                revert_min_possessions: 5,
                deescalate_min_possessions: 5,
                threat_absent_three_point_lt: 62,
                cooldown_possessions: 3,
                escalate_to_coverage: PnrCoverageKind::Ice,
            }];
        }
        engine.state.defense_plans[1]
            .set_adaptive_coverage(crate::AdaptiveCoverageState::default());
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].shell_structure,
            DefensiveShellStructure::Zone23
        );

        for i in 1u32..=20 {
            engine.state.possession_id = i;
            engine.record_defense_possession_outcome(1, 0, 3);
            if engine.state.defense_plans[1].adaptive_coverage().escalated {
                break;
            }
        }
        assert!(engine.state.defense_plans[1].adaptive_coverage().escalated);
        assert_eq!(engine.audit_defensive_coverage(1), PnrCoverageKind::Ice);
        assert_eq!(
            engine.coach_intents[1].shell_structure,
            DefensiveShellStructure::ManToMan,
            "escalated zone_2_3 must drop out of Zone23 shell into ManToMan Ice"
        );

        // 连续 0 分守住触发回退后，必须自动恢复 Zone23 联防外壳与 Drop 覆盖
        for i in 101u32..=130 {
            engine.state.possession_id = i;
            engine.record_defense_possession_outcome(1, 0, 0);
            if !engine.state.defense_plans[1].adaptive_coverage().escalated {
                break;
            }
        }
        assert!(!engine.state.defense_plans[1].adaptive_coverage().escalated);
        assert_eq!(engine.audit_defensive_coverage(1), PnrCoverageKind::Drop);
        assert_eq!(
            engine.coach_intents[1].shell_structure,
            DefensiveShellStructure::Zone23,
            "de-escalated zone_2_3 must automatically restore Zone23 shell"
        );
    }

    #[test]
    fn test_m65_three_quarter_press_triggers_in_q4_trailing_high_pressure_defense() {
        use crate::engine::l4_coach::coach_intent::BallPressureZone;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.base_scheme = 1; // Switch (ManToMan)
            gp.help_shrink_level = 42; // perimeter_pressure = 0.6088 >= 0.60
        }
        engine.teams[1].tactics.full_court_press_clutch = false;
        engine.state.full_court_press[1] = false;
        engine.state.quarter = 4;
        engine.state.game_clock_ds = 2400; // 4:00 left in Q4
        engine.state.team_states[0].score_on_court = 100;
        engine.state.team_states[1].score_on_court = 93; // trailing by 7
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::ThreeQuarter
        );

        // Leading by 2 -> reverts to HalfCourt
        engine.state.team_states[1].score_on_court = 102;
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::HalfCourt
        );
    }

    #[test]
    fn test_m65_1_adaptive_outcome_is_idempotent_per_possession_id() {
        use crate::enums::PnrCoverageKind;
        use hoops_spec::CompiledAdaptationTrigger;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        let gp_id = engine.state.defense_plans[1].gameplan_id();
        if let Some(gp) = engine.defenses.get_mut(&gp_id) {
            gp.base_scheme = 0;
            gp.adaptation_triggers = vec![CompiledAdaptationTrigger {
                watch_coverage: PnrCoverageKind::Drop,
                min_possessions: 5,
                prior_weight: 4.0,
                prior_ppp: 1.05,
                escalate_ppp_threshold: 1.18,
                deescalate_ppp_threshold: 0.96,
                revert_if_escalated_ppp_exceeds: 1.28,
                revert_min_possessions: 5,
                deescalate_min_possessions: 5,
                threat_absent_three_point_lt: 65,
                cooldown_possessions: 3,
                escalate_to_coverage: PnrCoverageKind::HighShowAndRecover,
            }];
        }
        engine.state.defense_plans[1]
            .set_adaptive_coverage(crate::AdaptiveCoverageState::default());
        engine.refresh_coach_intents();

        // 同一 possession_id 下连续触发 5 次事件（如盖帽/犯规/出界/篮板等），必须严格只计账 1 次
        engine.state.possession_id = 77;
        for _ in 0..5 {
            engine.record_defense_possession_outcome(1, 0, 3);
        }
        let st = engine.state.defense_plans[1].adaptive_coverage();
        assert_eq!(st.n_possessions, 1);
        assert_eq!(st.observed_points, 3);

        // 切换到新 possession_id 78 后才允许再次计账
        engine.state.possession_id = 78;
        engine.record_defense_possession_outcome(1, 0, 0);
        let st2 = engine.state.defense_plans[1].adaptive_coverage();
        assert_eq!(st2.n_possessions, 2);
        assert_eq!(st2.observed_points, 3);
    }

    #[test]
    fn test_m65_1_pre_switch_committed_is_consumed_once_per_event() {
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        engine.player_harnesses[6].pre_switch_committed = true;
        engine.player_harnesses[8].pre_switch_committed = true;
        assert!(engine.consume_pre_switch_triggered(1));
        assert!(
            !engine.consume_pre_switch_triggered(1),
            "second PnR in same possession must not inherit consumed pre_switch_committed"
        );
    }

    #[test]
    fn test_m65_2_zone_roles_follow_roster_height_and_perim_not_slot_order() {
        use crate::config_ir::AttrIdx;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        // 把一个 215cm 高大护框中锋放进 slot 0，把 185cm 敏捷外防后卫放进 slot 4
        let r0 = usize::from(engine.state.team_states[1].active_lineup_slots[0]) % 15;
        let r4 = usize::from(engine.state.team_states[1].active_lineup_slots[4]) % 15;
        engine.teams[1].players[r0].physical.height_cm = 215.0;
        engine.teams[1].players[r0].attributes[AttrIdx::InteriorDefense] = 95;
        engine.teams[1].players[r0].attributes[AttrIdx::Block] = 94;
        engine.teams[1].players[r0].attributes[AttrIdx::PerimeterDefense] = 55;
        engine.teams[1].players[r4].physical.height_cm = 185.0;
        engine.teams[1].players[r4].attributes[AttrIdx::InteriorDefense] = 45;
        engine.teams[1].players[r4].attributes[AttrIdx::Block] = 40;
        engine.teams[1].players[r4].attributes[AttrIdx::PerimeterDefense] = 95;
        engine.teams[1].players[r4].attributes[AttrIdx::LateralAgility] = 95;
        engine.teams[1].players[r4].attributes[AttrIdx::TopSpeed] = 94;

        engine.refresh_coach_intents();
        let zr = engine.coach_intents[1].zone_roles;
        assert_eq!(
            zr[0], 4,
            "tall rim-protector in slot 0 must receive Middle anchor zone role 4, got {zr:?}"
        );
        assert!(
            zr[4] <= 1,
            "fast perimeter guard in slot 4 must receive Top guard zone role 0/1, got {zr:?}"
        );
    }

    #[test]
    fn test_m65_2_press_override_force_off_beats_clutch_fcp_and_roundtrips_pel1() {
        use crate::engine::l4_coach::coach_intent::{BallPressureZone, PressOverride};
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        engine.teams[1].tactics.full_court_press_clutch = true;
        engine.state.quarter = 4;
        engine.state.game_clock_ds = 1200; // 2:00 left in Q4
        engine.state.team_states[0].score_on_court = 100;
        engine.state.team_states[1].score_on_court = 92; // trailing by 8
        engine.action_ledgers[1].press_override = PressOverride::Auto;
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::FullCourtPress
        );

        // 教练显式关闭紧逼（ForceOff）后，不得被末节 clutch_fcp_trigger 覆盖
        engine.action_ledgers[1].press_override = PressOverride::ForceOff;
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::HalfCourt
        );

        // PEL1 + COI1 TLV 完整往返保留 press_override / last_adaptation_possession_id / zone_roles / press_scheme
        engine.action_ledgers[1].last_adaptation_possession_id = 42;
        let mut pel_buf = Vec::new();
        crate::engine::l3_cognition::harness::write_ael1_tlv(&engine.action_ledgers, &mut pel_buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&pel_buf);
        let dec_pel = crate::engine::l3_cognition::harness::read_ael1_tlv_opt(&mut r)
            .unwrap()
            .unwrap();
        assert_eq!(dec_pel, engine.action_ledgers);

        let mut coi_buf = Vec::new();
        crate::engine::l3_cognition::harness::write_coi1_tlv(&engine.coach_intents, &mut coi_buf);
        let mut r2 = crate::canonical_le_bytes::CanonicalReader::new(&coi_buf);
        let dec_coi = crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r2)
            .unwrap()
            .unwrap();
        assert_eq!(dec_coi, engine.coach_intents);
    }
}
