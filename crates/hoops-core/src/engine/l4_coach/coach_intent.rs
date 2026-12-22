//! L4 教练共享意图（CoachIntent）与纯球队战术配置/回合初始化支持。
//!
//! 严格遵守 Emergence v2 边界：
//! - 教练只向**己方球员**提供共享原则先验（`CoachIntent`），绝不下发逐拍坐标或强阶段倒计时。
//! - 防守方与进攻方各自拥有独立的 `CoachIntent`，互不读取对方配置。

use crate::engine::SimulationEngine;
use crate::tactics::assign_initial_defensive_matchups;
use crate::{commands::*, config_ir::*, enums::*, state::*};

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

/// L4 教练发给己方的共享进攻概念先验（0-alloc, `Copy`）。
///
/// 用于引导半场结构性落位与弧顶发起触发语法（随后自然流入 Read & React），
/// 绝不作为硬编码逐拍脚本或固定拍数状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PlayConcept {
    /// 5-Out 动态空间：五人拉开三分线外，重传切、突分与外线牵制
    FiveOutMotion = 0,
    /// 高位挡拆拉开：持球人在弧顶发起高位挡拆，其余三人分占两底角与弱侧翼
    #[default]
    HighPnrSpread = 1,
    /// 双高位牛角（Horns）：两名大个子落位两肘区，两射手占两底角，持球人在弧顶选侧挡拆发起
    HornsAction = 2,
    /// 4-Out 1-In：四外一内（弱侧扣篮位/低位轴心 + 外线四射手）
    FourOutOneIn = 3,
    /// 高位策应/分裂切出（Split Action / High Post Hub）：肘区轴心发牌配合无球掩护兜出
    SplitAction = 4,
    /// 低位单打/错位惩罚（Post Iso）：低位要位惩罚换防错位与内线强吃
    PostIso = 5,
}

impl PlayConcept {
    pub const COUNT: usize = 6;
    pub const ALL: [Self; Self::COUNT] = [
        Self::FiveOutMotion,
        Self::HighPnrSpread,
        Self::HornsAction,
        Self::FourOutOneIn,
        Self::SplitAction,
        Self::PostIso,
    ];

    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::FiveOutMotion,
            1 => Self::HighPnrSpread,
            2 => Self::HornsAction,
            3 => Self::FourOutOneIn,
            4 => Self::SplitAction,
            5 => Self::PostIso,
            _ => Self::HighPnrSpread,
        }
    }

    #[inline]
    pub fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::FiveOutMotion),
            1 => Ok(Self::HighPnrSpread),
            2 => Ok(Self::HornsAction),
            3 => Ok(Self::FourOutOneIn),
            4 => Ok(Self::SplitAction),
            5 => Ok(Self::PostIso),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "PlayConcept",
                value: u32::from(v),
            }),
        }
    }
}

/// 单支球队的本场战术效率账本（0-alloc, `Copy`，纳入 `HSC3` 检查点序列化）。
///
/// 追踪 6 种 `PlayConcept` 的回合使用次数与累计得分、连发计数与暂停后 ATO 标记，
/// 供 L4 教练在回合级动态战术调度中进行贝叶斯 PPP 反馈与防连发衰减。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayEfficiencyLedger {
    pub attempts: [u16; PlayConcept::COUNT],
    pub points: [u16; PlayConcept::COUNT],
    pub last_concept: PlayConcept,
    pub consecutive_same: u8,
    pub last_possession_id: u32,
    pub last_possession_score: u16,
    pub ato_pending: bool,
    /// M65.1: 防守自适应回合幂等门，确保同一 `possession_id` 严格只计账一次。
    pub last_adaptation_possession_id: u32,
    /// M65.2: 手动紧逼覆盖模式（Auto / ForceOn / ForceOff）。
    pub press_override: PressOverride,
}

impl Default for PlayEfficiencyLedger {
    fn default() -> Self {
        Self {
            attempts: [0; PlayConcept::COUNT],
            points: [0; PlayConcept::COUNT],
            last_concept: PlayConcept::HighPnrSpread,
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

/// L4 教练发给**己方球员**的共享战术意图先验（0-alloc, `Copy`）。
///
/// 球员在 `l3_cognition::affordance` 与 `l3_cognition::policy` 中仅将己方 `CoachIntent`
/// 作为效用偏置参考，永不作为硬坐标或硬状态机命令。
/// M66: 进攻战术阶段分支状态（0-alloc, `Copy`，纳入 `COI1` TLV）。
/// 严格由进攻方公开 `WorldBelief` 与物理事件（掩护接触、传球完成、超时破产）驱动，绝不读取防守方私密计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TacticalBranch {
    /// 未进入半场战术或回合已终止
    #[default]
    None = 0,
    /// Phase 0：起手与掩护/轴心落位（控球组织 + 掩护人上提设墙）
    InitiatingAction = 1,
    /// Phase 1A：掩护成形/挂住防守 → 持球沿掩护肩线下顺攻筐 + 掩护人顺下 + 弱侧提上
    PnrAttackDownhill = 2,
    /// Phase 1B：观测到防守沉退（Drop/Under） → 借掩护干拔三分/抛投或掩护人外弹
    PnrPunishDrop = 3,
    /// Phase 1C：观测到双人夹击（Blitz/Hedge） → 短顺下 4v3 口袋球/转移球
    PnrShortRollEscape = 4,
    /// Phase 1D：观测到换防（Switch） → 惩罚体型/速度错位单打或内线要位
    PnrPunishSwitch = 5,
    /// Phase 1E：高位轴心持球（Split/Horns） → 无球分裂掩护与空切反跑
    HubSplitAction = 6,
    /// Phase 2：主战术超时/被破坏 → 强弱侧转移球触发二次边路挡拆/衔接
    SecondarySwingCounter = 7,
}

impl TacticalBranch {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::InitiatingAction => "initiating_action",
            Self::PnrAttackDownhill => "pnr_attack_downhill",
            Self::PnrPunishDrop => "pnr_punish_drop",
            Self::PnrShortRollEscape => "pnr_short_roll_escape",
            Self::PnrPunishSwitch => "pnr_punish_switch",
            Self::HubSplitAction => "hub_split_action",
            Self::SecondarySwingCounter => "secondary_swing_counter",
        }
    }

    #[inline]
    pub fn try_from_u8(v: u8) -> Result<Self, crate::canonical_le_bytes::DecodeError> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::InitiatingAction),
            2 => Ok(Self::PnrAttackDownhill),
            3 => Ok(Self::PnrPunishDrop),
            4 => Ok(Self::PnrShortRollEscape),
            5 => Ok(Self::PnrPunishSwitch),
            6 => Ok(Self::HubSplitAction),
            7 => Ok(Self::SecondarySwingCounter),
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "TacticalBranch",
                value: u32::from(v),
            }),
        }
    }

    #[inline]
    pub const fn is_pnr_read_phase(self) -> bool {
        matches!(
            self,
            Self::PnrAttackDownhill
                | Self::PnrPunishDrop
                | Self::PnrShortRollEscape
                | Self::PnrPunishSwitch
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoachIntent {
    // --- 进攻共享原则 ---
    /// 共享进攻起手与结构空间概念先验
    pub play_concept: PlayConcept,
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
    /// M66: 当前进攻战术执行分支（严格由公开 WorldBelief 与物理事件推进）
    pub tactical_branch: TacticalBranch,
}

impl Default for CoachIntent {
    fn default() -> Self {
        Self {
            play_concept: PlayConcept::HighPnrSpread,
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
            tactical_branch: TacticalBranch::None,
        }
    }
}

pub(in crate::engine) fn select_initial_play(
    playbooks: &[CompiledPlaybook],
    weights: &[(String, f64)],
    default_play: PlayId,
) -> PlayId {
    for (id, weight) in weights {
        if *weight > 0.0 {
            if let Some(play) = playbooks.iter().find(|play| play.play_id.as_str() == id) {
                return play.play_id;
            }
        }
    }
    default_play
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

    pub fn assign_lineup_roles(&self, team_idx: usize, concept: PlayConcept) -> [OffensiveRole; 5] {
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

            let is_hub = (pv >= 84 && pa >= 80)
                || (pv >= 80 && pass_t >= 0.65)
                || (has_dimer && pv >= 80)
                || (matches!(concept, PlayConcept::SplitAction | PlayConcept::HornsAction)
                    && pv >= 82
                    && pa >= 80
                    && tp < 82);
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
        let has_high_post_hub = active_slots[..active_len]
            .iter()
            .any(|&s| assigned[s] && roles[s] == OffensiveRole::HighPostHub);
        let unassigned_ball_handlers = active_slots[..active_len]
            .iter()
            .filter(|&&s| {
                !assigned[s]
                    && self.teams[team_idx].players[usize::from(lineup[s]) % 15].attributes
                        [AttrIdx::BallHandle]
                        >= 76
            })
            .count();
        let offball_shooter_first =
            matches!(concept, PlayConcept::SplitAction | PlayConcept::HornsAction)
                && has_high_post_hub
                && unassigned_ball_handlers >= 2;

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

    /// 严格基于公开 `WorldBelief` 汇总出的己方 `GameMemory` 与公开观测侧车，推断对手防守挡拆习惯（绝不偷读对手私有意图或防守计划）。
    pub(in crate::engine) fn observed_opponent_coverage_for_offense(
        &self,
        team_idx: usize,
    ) -> Option<PnrCoverageKind> {
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let mut max_under = 0.0_f32;
        let mut max_switch = 0.0_f32;
        let mut max_double = 0.0_f32;
        for (pos, &r) in lineup.iter().enumerate() {
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let mem = &self.player_harnesses[team_idx * 5 + pos].memory;
            max_under = max_under.max(mem.opp_pnr_under_ema);
            max_switch = max_switch.max(mem.opp_pnr_switch_ema);
            max_double = max_double.max(mem.double_team_freq_ema);
        }
        if max_double >= 0.28 {
            return Some(PnrCoverageKind::Blitz);
        }
        if max_switch >= 0.34 && max_switch >= max_under {
            return Some(PnrCoverageKind::Switch);
        }
        if max_under >= 0.34 {
            return Some(PnrCoverageKind::Drop);
        }
        match self.intent.observed_coverage[team_idx] {
            1 => Some(PnrCoverageKind::Drop),
            2 => Some(PnrCoverageKind::Switch),
            3 => Some(PnrCoverageKind::Blitz),
            4 => Some(PnrCoverageKind::Ice),
            5 => Some(PnrCoverageKind::HighShowAndRecover),
            _ => None,
        }
    }

    /// 计算己方 6 种 `PlayConcept` 的动态调度权重（0-alloc、严格只读己方配置/阵容/公开观测与本场效率账本）。
    pub fn compute_dynamic_play_weights(
        &self,
        team_idx: usize,
        is_ato: bool,
    ) -> [f64; PlayConcept::COUNT] {
        let tactics = &self.teams[team_idx].tactics;
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let ledger = &self.play_ledgers[team_idx];

        let mut shooters_count = 0u8;
        let mut bigs_count = 0u8;
        let mut hub_count = 0u8;
        let mut post_big_count = 0u8;
        let mut min_three = 99u8;
        for &r in &lineup {
            if r != ROSTER_IDX_NONE {
                let snap = &self.teams[team_idx].players[usize::from(r) % 15];
                let tp = snap.attributes[AttrIdx::ThreePoint];
                let st = snap.attributes[AttrIdx::Strength];
                let pv = snap.attributes[AttrIdx::PassVision];
                let pc = snap.attributes[AttrIdx::PostControl];
                if tp >= 72 {
                    shooters_count += 1;
                }
                if snap.physical.height_cm >= 203.0
                    || (snap.physical.weight_kg >= 102.0 && st >= 82)
                {
                    bigs_count += 1;
                    if pv >= 84 {
                        hub_count += 1;
                    }
                    if pc >= 74 {
                        post_big_count += 1;
                    }
                }
                if tp < min_three {
                    min_three = tp;
                }
            }
        }

        // 修复 default_spacing 0..=100 标度：>=78 偏向五外，<=55 偏向四外一内/低位
        let spacing_01 = (f64::from(tactics.default_spacing) / 100.0).clamp(0.0, 1.0);
        let mut weights = [0.0_f64; PlayConcept::COUNT];
        // 阵容属性与 default_spacing 先验
        weights[PlayConcept::FiveOutMotion.as_u8() as usize] =
            if min_three >= 68 && shooters_count >= 4 {
                0.35
            } else {
                0.12
            } + if tactics.default_spacing >= 78 {
                0.25
            } else {
                spacing_01 * 0.10
            };
        weights[PlayConcept::HighPnrSpread.as_u8() as usize] =
            0.30 + if bigs_count >= 1 && shooters_count >= 3 {
                0.20
            } else {
                0.06
            } + if (56..=82).contains(&tactics.default_spacing) {
                0.12
            } else {
                0.04
            };
        weights[PlayConcept::HornsAction.as_u8() as usize] =
            if bigs_count >= 2 { 0.32 } else { 0.14 };
        weights[PlayConcept::FourOutOneIn.as_u8() as usize] = if min_three < 65 && bigs_count >= 1 {
            0.36
        } else {
            0.10
        } + if tactics.default_spacing <= 55 {
            0.28
        } else {
            (1.0 - spacing_01) * 0.10
        };
        weights[PlayConcept::SplitAction.as_u8() as usize] =
            if hub_count >= 1 && shooters_count >= 3 {
                0.34
            } else {
                0.12
            } + if tactics.default_spacing >= 76 {
                0.08
            } else {
                0.0
            };
        weights[PlayConcept::PostIso.as_u8() as usize] =
            if post_big_count >= 1 { 0.22 } else { 0.08 }
                + if tactics.default_spacing <= 68 {
                    0.12
                } else {
                    0.0
                };

        // 叠加球队配置的 play_weights（8 套 playbooks/*.toml 均有明确语义映射）
        if !tactics.play_weights.is_empty() {
            for w in &mut weights {
                *w *= 0.35;
            }
            for (play_id, weight) in &tactics.play_weights {
                if *weight <= 0.0 {
                    continue;
                }
                let w = (*weight).min(1.0);
                let bytes = play_id.as_bytes();
                let contains_ci = |needle: &[u8]| -> bool {
                    bytes.len() >= needle.len()
                        && bytes.windows(needle.len()).any(|win| {
                            win.iter()
                                .zip(needle.iter())
                                .all(|(a, b)| a.to_ascii_lowercase() == *b)
                        })
                };
                if contains_ci(b"split") || contains_ci(b"high_post") || contains_ci(b"hub") {
                    weights[PlayConcept::SplitAction.as_u8() as usize] += w * 1.10;
                } else if contains_ci(b"post_iso") || contains_ci(b"iso") {
                    weights[PlayConcept::PostIso.as_u8() as usize] += w * 1.10;
                } else if contains_ci(b"horns") {
                    weights[PlayConcept::HornsAction.as_u8() as usize] += w * 1.10;
                } else if contains_ci(b"five_out") || contains_ci(b"5out") || contains_ci(b"motion")
                {
                    weights[PlayConcept::FiveOutMotion.as_u8() as usize] += w * 1.10;
                } else if contains_ci(b"ato_") {
                    weights[PlayConcept::FiveOutMotion.as_u8() as usize] += w * 0.60;
                    weights[PlayConcept::HornsAction.as_u8() as usize] += w * 0.50;
                } else if contains_ci(b"4out") || contains_ci(b"dunker") || contains_ci(b"post") {
                    weights[PlayConcept::FourOutOneIn.as_u8() as usize] += w * 1.10;
                } else if contains_ci(b"spain")
                    || contains_ci(b"pnr")
                    || contains_ci(b"spread")
                    || contains_ci(b"pick")
                {
                    weights[PlayConcept::HighPnrSpread.as_u8() as usize] += w * 1.10;
                }
            }
        }

        // 1) 场景因子：ATO 暂停后与末节最后 3 分钟关键球
        if is_ato {
            weights[PlayConcept::HornsAction.as_u8() as usize] *= 1.45;
            weights[PlayConcept::FiveOutMotion.as_u8() as usize] *= 1.35;
            weights[PlayConcept::SplitAction.as_u8() as usize] *= 1.15;
        }
        let is_clutch = self.state.quarter >= 4 && self.state.game_clock_ds <= 1800;
        if is_clutch {
            weights[PlayConcept::HighPnrSpread.as_u8() as usize] *= 1.35;
            weights[PlayConcept::FiveOutMotion.as_u8() as usize] *= 1.25;
        }

        // 2) 公开防守针对因子（仅读己方基于 WorldBelief 观测到的对手防守习惯）
        if let Some(obs_cov) = self.observed_opponent_coverage_for_offense(team_idx) {
            match obs_cov {
                PnrCoverageKind::Drop => {
                    weights[PlayConcept::HighPnrSpread.as_u8() as usize] *= 1.30;
                    weights[PlayConcept::HornsAction.as_u8() as usize] *= 1.25;
                    weights[PlayConcept::SplitAction.as_u8() as usize] *= 1.25;
                }
                PnrCoverageKind::Switch => {
                    weights[PlayConcept::PostIso.as_u8() as usize] *= 1.45;
                    weights[PlayConcept::SplitAction.as_u8() as usize] *= 1.25;
                    weights[PlayConcept::FourOutOneIn.as_u8() as usize] *= 1.20;
                }
                PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover => {
                    weights[PlayConcept::FiveOutMotion.as_u8() as usize] *= 1.35;
                    weights[PlayConcept::HornsAction.as_u8() as usize] *= 1.30;
                }
                PnrCoverageKind::Ice => {
                    weights[PlayConcept::HornsAction.as_u8() as usize] *= 1.20;
                    weights[PlayConcept::FiveOutMotion.as_u8() as usize] *= 1.20;
                }
            }
        }

        // 3) 本场 PPP 效率反馈因子：贝叶斯平滑 (pts + 4.2) / (att + 4.0) 相对 1.05 映射至 [0.65, 1.35]
        for (i, w) in weights.iter_mut().enumerate() {
            let ppp = (f64::from(ledger.points[i]) + 4.2) / (f64::from(ledger.attempts[i]) + 4.0);
            let eff_factor = (ppp / 1.05).clamp(0.65, 1.35);
            *w *= eff_factor;
        }

        // 4) 防连发衰减因子：连续 1 次同战术 ×0.70，连续 >=2 次 ×0.42
        if ledger.last_possession_id != u32::MAX {
            let last_i = ledger.last_concept.as_u8() as usize;
            if ledger.consecutive_same >= 2 {
                weights[last_i] *= 0.42;
            } else if ledger.consecutive_same >= 1 {
                weights[last_i] *= 0.70;
            }
        }

        weights
    }

    fn sample_play_concept_from_weights(
        seed: u64,
        team_idx: usize,
        possession_id: u32,
        weights: &[f64; PlayConcept::COUNT],
    ) -> PlayConcept {
        let mut total = 0.0_f64;
        for &w in weights {
            if w > 0.0 {
                total += w;
            }
        }
        if total <= 0.0 {
            return PlayConcept::HighPnrSpread;
        }
        let hash_in = seed
            ^ ((team_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95))
            ^ (u64::from(possession_id).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let u = splitmix64_unit(hash_in) * total;
        let mut acc = 0.0_f64;
        for (i, &w) in weights.iter().enumerate() {
            if w <= 0.0 {
                continue;
            }
            acc += w;
            if u < acc {
                return PlayConcept::from_u8(i as u8);
            }
        }
        PlayConcept::HighPnrSpread
    }

    /// 新进攻回合建立时结算上一回合得分效率并抽取本回合 `PlayConcept`（0-alloc）。
    pub(in crate::engine) fn advance_play_pool_for_possession(
        &mut self,
        off_idx: usize,
        is_ato_inbound: bool,
        live_transition: bool,
    ) {
        let poss_id = self.state.possession_id;
        let cur_score = self.state.team_states[off_idx].score_on_court;

        // 1. 结算上一回合得分增量到本场效率账本
        if self.play_ledgers[off_idx].last_possession_id != u32::MAX
            && self.play_ledgers[off_idx].last_possession_id != poss_id
        {
            let delta = cur_score.saturating_sub(self.play_ledgers[off_idx].last_possession_score);
            let idx = self.play_ledgers[off_idx].last_concept.as_u8() as usize;
            self.play_ledgers[off_idx].attempts[idx] =
                self.play_ledgers[off_idx].attempts[idx].saturating_add(1);
            self.play_ledgers[off_idx].points[idx] =
                self.play_ledgers[off_idx].points[idx].saturating_add(delta);
        }

        let is_ato = !live_transition && (is_ato_inbound || self.play_ledgers[off_idx].ato_pending);
        if is_ato {
            self.play_ledgers[off_idx].ato_pending = false;
            self.play_ledgers[1 - off_idx].ato_pending = false;
        }

        // 2. 仅当进入新回合（或首次初始化）时重新抽取 PlayConcept
        if self.play_ledgers[off_idx].last_possession_id != poss_id {
            let weights = self.compute_dynamic_play_weights(off_idx, is_ato);
            let chosen =
                Self::sample_play_concept_from_weights(self.seed, off_idx, poss_id, &weights);
            let ledger = &mut self.play_ledgers[off_idx];
            if ledger.last_possession_id != u32::MAX && chosen == ledger.last_concept {
                ledger.consecutive_same = ledger.consecutive_same.saturating_add(1);
            } else {
                ledger.consecutive_same = 1;
            }
            ledger.last_concept = chosen;
            ledger.last_possession_id = poss_id;
            ledger.last_possession_score = cur_score;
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
        let spacing_bias = (0.40 + (avg_three - 60.0) / 80.0).clamp(0.30, 0.92) as f32;

        // 若本队已在当前/历史回合中由动态调度器选定概念，则沿用该概念；否则按权重确定性采样初始概念
        let play_concept = if self.play_ledgers[team_idx].last_possession_id != u32::MAX {
            self.play_ledgers[team_idx].last_concept
        } else {
            let weights = self
                .compute_dynamic_play_weights(team_idx, self.play_ledgers[team_idx].ato_pending);
            Self::sample_play_concept_from_weights(
                self.seed,
                team_idx,
                self.state.possession_id,
                &weights,
            )
        };

        let slot_roles = self.assign_lineup_roles(team_idx, play_concept);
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
        let press_override = self.play_ledgers[team_idx].press_override;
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

        CoachIntent {
            play_concept,
            slot_roles,
            def_roles,
            spacing_bias,
            screen_bias: match play_concept {
                PlayConcept::HornsAction => 0.84,
                PlayConcept::HighPnrSpread => 0.82,
                PlayConcept::SplitAction => 0.74,
                PlayConcept::FourOutOneIn => 0.62,
                PlayConcept::FiveOutMotion => 0.54,
                PlayConcept::PostIso => 0.44,
            },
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
            tactical_branch: self.coach_intents[team_idx].tactical_branch,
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

    pub fn team_defense_strategy(&self, team_idx: usize) -> Option<&CompiledTeamDefenseStrategyV2> {
        self.defense_strategy
            .as_ref()?
            .teams
            .get(team_idx)?
            .as_ref()
    }

    pub fn lineup_constraints(&self, def_idx: usize) -> Option<CompiledLineupConstraintsV2> {
        self.team_defense_strategy(def_idx)
            .map(|strategy| strategy.lineup_constraints)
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
            && self.play_ledgers[def_idx].last_adaptation_possession_id == poss_id
        {
            return;
        }
        self.play_ledgers[def_idx].last_adaptation_possession_id = poss_id;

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

    /// M66: 进攻战术阶段与分支状态机（每活球 tick 执行一次，严格只读进攻方公开 `WorldBelief` 与物理事件）。
    ///
    /// - Phase 0 (`InitiatingAction`): 半场起手（掩护上提 / 高位轴心接球）；
    /// - Phase 1 (`PnrAttackDownhill` / `PnrPunishDrop` / `PnrShortRollEscape` / `PnrPunishSwitch` / `HubSplitAction`):
    ///   战术成功触发后按防守公开站位选择对应读解分支；
    /// - Phase 2 (`SecondarySwingCounter`): 主战术超时或被破坏 → 弱侧转移球并重新发起二次挡拆。
    pub(in crate::engine) fn step_tactical_execution(&mut self, off_idx: usize) {
        let def_idx = 1 - off_idx;
        let Some(owner_slot) = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)
        else {
            return;
        };
        if !self.state.ball_in_frontcourt || self.state.shot_clock_ds.unwrap_or(240) < 32 {
            self.coach_intents[off_idx].tactical_branch = TacticalBranch::None;
            if !self.state.ball_in_frontcourt {
                self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Forming;
                self.state.play_phase_idx[off_idx] = 0;
                self.state.play_phase_elapsed_ds[off_idx] = 0;
            }
            return;
        }

        let belief = self.player_harnesses[owner_slot].belief;
        if !belief.actors[owner_slot].active {
            return;
        }
        let h_xy = belief.actors[owner_slot].pos_xy;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let h_dist_rim = libm::hypot(rim_xy.0 - h_xy[0], rim_xy.1 - h_xy[1]);
        let owner_pos = owner_slot % 5;
        let owner_role = self.coach_intents[off_idx].slot_roles[owner_pos];
        let concept = self.coach_intents[off_idx].play_concept;

        // 统计进攻方公开观测中的掩护就绪态与防守近身人数
        let mut planted_screener_slot: Option<usize> = None;
        for t_pos in 0..5 {
            let t_slot = off_idx * 5 + t_pos;
            if t_slot == owner_slot || !belief.actors[t_slot].active {
                continue;
            }
            let ts = &belief.actors[t_slot];
            let td = libm::hypot(ts.pos_xy[0] - h_xy[0], ts.pos_xy[1] - h_xy[1]);
            if ts.action_cue == crate::enums::PlayerActionState::SetScreen as u8 && td <= 3.2 {
                planted_screener_slot = Some(t_slot);
                break;
            }
        }
        let screen_engaged = self.state.screen_ready_ticks[off_idx] >= 2
            || self.state.play_screen_contact_ds[off_idx] >= 1
            || planted_screener_slot.is_some();

        let scr_xy_opt = planted_screener_slot.map(|s| belief.actors[s].pos_xy);
        let scr_rim_opt = scr_xy_opt.map(|sxy| libm::hypot(rim_xy.0 - sxy[0], rim_xy.1 - sxy[1]));
        let mut saw_switch_cue = false;
        let mut handler_def_slot: Option<usize> = None;
        let mut handler_def_d = 99.0_f64;
        let mut def_dh = [99.0_f64; 5];
        for (d_pos, dh_out) in def_dh.iter_mut().enumerate() {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let dh = libm::hypot(ds.pos_xy[0] - h_xy[0], ds.pos_xy[1] - h_xy[1]);
            *dh_out = dh;
            if dh < handler_def_d {
                handler_def_d = dh;
                handler_def_slot = Some(d_slot);
            }
            if ds.signal_cue == crate::PublicCue::SwitchCall as u8 {
                saw_switch_cue = true;
            }
        }
        let mut close_def_count = 0u8;
        for (d_pos, &dh) in def_dh.iter().enumerate() {
            let d_slot = def_idx * 5 + d_pos;
            if dh > 1.78 {
                continue;
            }
            let ds = &belief.actors[d_slot];
            // M66.1 第一性原理夹击判定：真实 Blitz/Trap 是双人紧逼持球人（<=1.78m）；
            // 主防人（handler_def_slot）永不被排除，仅过滤站在掩护身后沉退/跟防掩护人的第二防守者。
            let is_sagging_behind_screen = Some(d_slot) != handler_def_slot
                && dh > 1.38
                && match (scr_xy_opt, scr_rim_opt) {
                    (Some(sxy), Some(scr_rim)) => {
                        let d_scr = libm::hypot(ds.pos_xy[0] - sxy[0], ds.pos_xy[1] - sxy[1]);
                        let d_rim = libm::hypot(rim_xy.0 - ds.pos_xy[0], rim_xy.1 - ds.pos_xy[1]);
                        d_scr + 0.15 < dh || d_rim + 0.65 < scr_rim
                    }
                    _ => false,
                };
            if !is_sagging_behind_screen {
                close_def_count = close_def_count.saturating_add(1);
            }
        }
        let mut nearest_scr_def_d = 99.0_f64;
        let mut nearest_scr_def_rim = 99.0_f64;
        if let Some(sxy) = scr_xy_opt {
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                if Some(d_slot) == handler_def_slot {
                    continue;
                }
                let ds = &belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let d_scr = libm::hypot(ds.pos_xy[0] - sxy[0], ds.pos_xy[1] - sxy[1]);
                if d_scr < nearest_scr_def_d {
                    nearest_scr_def_d = d_scr;
                    nearest_scr_def_rim =
                        libm::hypot(rim_xy.0 - ds.pos_xy[0], rim_xy.1 - ds.pos_xy[1]);
                }
            }
        }
        let paint_rim_dropper = if let Some(sxy) = scr_xy_opt {
            let scr_rim = libm::hypot(rim_xy.0 - sxy[0], rim_xy.1 - sxy[1]);
            nearest_scr_def_d >= 1.95 && nearest_scr_def_rim + 0.85 < scr_rim
        } else {
            false
        };

        let cur_branch = self.coach_intents[off_idx].tactical_branch;
        let cur_phase = self.state.play_phase_idx[off_idx];

        // 首次建立前场控球：启动 Phase 0 (InitiatingAction)
        if cur_branch == TacticalBranch::None {
            self.state.play_phase_idx[off_idx] = 0;
            self.state.play_phase_elapsed_ds[off_idx] = 0;
            self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Executing;
            self.coach_intents[off_idx].tactical_branch = TacticalBranch::InitiatingAction;
            return;
        }

        self.state.play_phase_elapsed_ds[off_idx] =
            self.state.play_phase_elapsed_ds[off_idx].saturating_add(1);
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];

        match cur_phase {
            0 => {
                // Phase 0 成功分支 1：掩护成形/接触 → 按持球人公开 WorldBelief 立即切入对应 PnR 读解分支
                if screen_engaged {
                    let branch = if close_def_count >= 2 {
                        TacticalBranch::PnrShortRollEscape
                    } else if saw_switch_cue {
                        TacticalBranch::PnrPunishSwitch
                    } else if paint_rim_dropper && h_dist_rim >= 5.5 {
                        TacticalBranch::PnrPunishDrop
                    } else {
                        TacticalBranch::PnrAttackDownhill
                    };
                    self.state.play_phase_idx[off_idx] = 1;
                    self.state.play_phase_elapsed_ds[off_idx] = 0;
                    self.intent.play_status[off_idx] =
                        crate::intent_state::PlayStatus::AdvantageCreated;
                    self.coach_intents[off_idx].tactical_branch = branch;
                } else if matches!(concept, PlayConcept::SplitAction | PlayConcept::HornsAction)
                    && owner_role == OffensiveRole::HighPostHub
                    && (3.2..=8.2).contains(&h_dist_rim)
                {
                    // Phase 0 成功分支 2：高位轴心在肘区/弧顶接球 → 触发分裂掩护/反跑分支
                    self.state.play_phase_idx[off_idx] = 1;
                    self.state.play_phase_elapsed_ds[off_idx] = 0;
                    self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Executing;
                    self.coach_intents[off_idx].tactical_branch = TacticalBranch::HubSplitAction;
                } else if elapsed >= 38 {
                    // Phase 0 失败分支（超时未成形）→ 判定 Broken，切入 Phase 2 转移球重启二次战术
                    self.state.play_phase_idx[off_idx] = 2;
                    self.state.play_phase_elapsed_ds[off_idx] = 0;
                    self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Broken;
                    self.coach_intents[off_idx].tactical_branch =
                        TacticalBranch::SecondarySwingCounter;
                }
            }
            1 => {
                // Phase 1 动态实时重判：若夹击在突破中途升级，立即转入短顺下出球分支；
                // 若球已成功出离夹击并由新持球人接管（不再受双人包夹），立即转回下顺攻击分支，避免后续传球残留虚假 Blitz 加分。
                if cur_branch.is_pnr_read_phase()
                    && cur_branch != TacticalBranch::PnrShortRollEscape
                    && close_def_count >= 2
                {
                    self.coach_intents[off_idx].tactical_branch =
                        TacticalBranch::PnrShortRollEscape;
                } else if cur_branch == TacticalBranch::PnrShortRollEscape && close_def_count <= 1 {
                    // 空间滞回（2.25m vs 1.78m）：仅当第二名防守人确实脱离夹击半径或新持球人接球脱困时切回，避免边界帧抖动
                    let near_blitz_defs = def_dh.iter().filter(|&&dh| dh < 2.25).count();
                    let new_owner_escaped =
                        self.player_harnesses[owner_slot].ball_acquired_tick > 0
                            && self.state.sim_tick.saturating_sub(
                                self.player_harnesses[owner_slot].ball_acquired_tick,
                            ) <= 3
                            && elapsed >= 2;
                    if near_blitz_defs <= 1 && (new_owner_escaped || elapsed >= 8) {
                        self.coach_intents[off_idx].tactical_branch =
                            TacticalBranch::PnrAttackDownhill;
                    }
                }
                if elapsed >= 32 {
                    // 第一波优势分支未形成终结 → 转入 Phase 2 强弱侧转移并重启二次挡拆
                    self.state.play_phase_idx[off_idx] = 2;
                    self.state.play_phase_elapsed_ds[off_idx] = 0;
                    self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Broken;
                    self.coach_intents[off_idx].tactical_branch =
                        TacticalBranch::SecondarySwingCounter;
                }
            }
            _ => {
                // Phase 2 (`SecondarySwingCounter`): 经过至少 0.4s 防抖后若二次掩护物理落位，切入 Phase 1 挡拆读解，
                // 既避免与 Phase 1 超时的同一残余掩护立即回弹，也杜绝二次挡拆“只挡不拆”
                if screen_engaged && elapsed >= 4 {
                    let branch = if close_def_count >= 2 {
                        TacticalBranch::PnrShortRollEscape
                    } else if saw_switch_cue {
                        TacticalBranch::PnrPunishSwitch
                    } else if paint_rim_dropper && h_dist_rim >= 5.5 {
                        TacticalBranch::PnrPunishDrop
                    } else {
                        TacticalBranch::PnrAttackDownhill
                    };
                    self.state.play_phase_idx[off_idx] = 1;
                    self.state.play_phase_elapsed_ds[off_idx] = 0;
                    self.intent.play_status[off_idx] =
                        crate::intent_state::PlayStatus::AdvantageCreated;
                    self.coach_intents[off_idx].tactical_branch = branch;
                } else {
                    // 转移球完成（新接球人在前场）或满 2.2s 后重启 Phase 0
                    let pass_just_caught = self
                        .state
                        .sim_tick
                        .saturating_sub(self.player_harnesses[owner_slot].ball_acquired_tick)
                        <= 2
                        && elapsed >= 4;
                    if pass_just_caught || elapsed >= 22 {
                        self.state.play_phase_idx[off_idx] = 0;
                        self.state.play_phase_elapsed_ds[off_idx] = 0;
                        self.intent.play_status[off_idx] =
                            crate::intent_state::PlayStatus::Executing;
                        self.coach_intents[off_idx].tactical_branch =
                            TacticalBranch::InitiatingAction;
                    }
                }
            }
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
        self.coach_intents[off_idx].tactical_branch = TacticalBranch::None;
        self.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Forming;
        self.state.transition_lanes = None;
        self.state.transition_window_ds[off_idx] = if live_transition {
            crate::engine::LIVE_TRANSITION_WINDOW_DS
        } else {
            0
        };
        self.advance_play_pool_for_possession(off_idx, is_ato_inbound, live_transition);
        self.refresh_coach_intents();
        // 仅当挂载了外部自定义 DecisionProvider 时触发 PlayCall 钩子（默认路径 0 堆分配）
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
            let legal = vec![
                crate::decision::LegalAction {
                    id: "intent_balanced".to_string(),
                    label: "Balanced Motion".to_string(),
                    description: "Balanced spacing and PnR priors".to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "intent_pnr".to_string(),
                    label: "Heavy PnR".to_string(),
                    description: "Emphasize ball screens and roll/pop".to_string(),
                    code_score: Some(0.95),
                },
                crate::decision::LegalAction {
                    id: "intent_space".to_string(),
                    label: "5-Out Spacing".to_string(),
                    description: "Maximize perimeter spacing and 3PT gravity".to_string(),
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
                "Choose offensive CoachIntent emphasis for this possession.",
                legal,
                ctx,
                &mut rng,
            ) {
                match choice.as_str() {
                    "intent_pnr" => {
                        self.coach_intents[off_idx].play_concept = PlayConcept::HighPnrSpread;
                        self.coach_intents[off_idx].screen_bias =
                            (self.coach_intents[off_idx].screen_bias + 0.18).min(0.95);
                        self.coach_intents[off_idx].slot_roles =
                            self.assign_lineup_roles(off_idx, PlayConcept::HighPnrSpread);
                        self.play_ledgers[off_idx].last_concept = PlayConcept::HighPnrSpread;
                    }
                    "intent_space" => {
                        self.coach_intents[off_idx].play_concept = PlayConcept::FiveOutMotion;
                        self.coach_intents[off_idx].spacing_bias =
                            (self.coach_intents[off_idx].spacing_bias + 0.15).min(0.95);
                        self.coach_intents[off_idx].slot_roles =
                            self.assign_lineup_roles(off_idx, PlayConcept::FiveOutMotion);
                        self.play_ledgers[off_idx].last_concept = PlayConcept::FiveOutMotion;
                    }
                    _ => {}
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

/// 根据球队配置的 `play_weights` 和 `sample` 选择进攻起手倾向（纯 L4 配置采样工具）。
pub fn select_offensive_play(
    playbooks: &[hoops_spec::CompiledPlaybook],
    play_weights: &[(String, f64)],
    previous: PlayId,
    shot_clock_ds: u16,
    is_ato: bool,
    sample: f64,
) -> PlayId {
    let mut total = 0.0_f64;
    for play in playbooks {
        if shot_clock_ds < play.min_shot_clock_ds {
            continue;
        }
        let configured = play_weights
            .iter()
            .find(|(id, _)| id == play.play_id.as_str())
            .map_or(0.0, |(_, w)| *w);
        if configured <= 0.0 {
            continue;
        }
        let mut mass = configured;
        if play.play_id == previous {
            mass *= 0.35;
        }
        if is_ato && play.play_id.as_str().starts_with("ato_") {
            mass *= 2.0;
        }
        total += mass;
    }
    if total <= 0.0 {
        return playbooks.first().map(|p| p.play_id).unwrap_or(previous);
    }
    let threshold = sample.clamp(0.0, 0.999_999_999) * total;
    let mut acc = 0.0_f64;
    let mut last_eligible = previous;
    for play in playbooks {
        if shot_clock_ds < play.min_shot_clock_ds {
            continue;
        }

        let configured = play_weights
            .iter()
            .find(|(id, _)| id == play.play_id.as_str())
            .map_or(0.0, |(_, w)| *w);
        if configured <= 0.0 {
            continue;
        }
        let mut mass = configured;
        if play.play_id == previous {
            mass *= 0.35;
        }
        if is_ato && play.play_id.as_str().starts_with("ato_") {
            mass *= 2.0;
        }
        last_eligible = play.play_id;
        acc += mass;
        if threshold < acc {
            return play.play_id;
        }
    }
    last_eligible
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
        engine.play_ledgers[1].press_override = PressOverride::Auto;
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::FullCourtPress
        );

        // 教练显式关闭紧逼（ForceOff）后，不得被末节 clutch_fcp_trigger 覆盖
        engine.play_ledgers[1].press_override = PressOverride::ForceOff;
        engine.refresh_coach_intents();
        assert_eq!(
            engine.coach_intents[1].ball_pressure_zone,
            BallPressureZone::HalfCourt
        );

        // PEL1 + COI1 TLV 完整往返保留 press_override / last_adaptation_possession_id / zone_roles / press_scheme
        engine.play_ledgers[1].last_adaptation_possession_id = 42;
        let mut pel_buf = Vec::new();
        crate::engine::l3_cognition::harness::write_pel1_tlv(&engine.play_ledgers, &mut pel_buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&pel_buf);
        let dec_pel = crate::engine::l3_cognition::harness::read_pel1_tlv_opt(&mut r)
            .unwrap()
            .unwrap();
        assert_eq!(dec_pel, engine.play_ledgers);

        let mut coi_buf = Vec::new();
        crate::engine::l3_cognition::harness::write_coi1_tlv(&engine.coach_intents, &mut coi_buf);
        let mut r2 = crate::canonical_le_bytes::CanonicalReader::new(&coi_buf);
        let dec_coi = crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r2)
            .unwrap()
            .unwrap();
        assert_eq!(dec_coi, engine.coach_intents);
    }

    #[test]
    fn test_m66_tactical_branch_transitions_and_coi1_roundtrip() {
        use crate::engine::l4_coach::coach_intent::TacticalBranch;
        let mut engine = crate::engine::l3_cognition::make_test_engine_for_coach(42);
        engine.state.ball_in_frontcourt = true;
        engine.state.shot_clock_ds = Some(180);
        engine.state.ball.owner_slot = Some(0);
        engine.player_harnesses[0].belief.actors[0].active = true;
        engine.player_harnesses[0].belief.actors[0].pos_xy = [5.5, 0.0];
        engine.player_harnesses[0].belief.actors[4].active = true;
        engine.player_harnesses[0].belief.actors[4].pos_xy = [6.2, 1.2];
        // Defender 5 guarding handler closely
        engine.player_harnesses[0].belief.actors[5].active = true;
        engine.player_harnesses[0].belief.actors[5].pos_xy = [6.8, 0.1];

        // 1. First frontcourt tick -> Phase 0 InitiatingAction
        engine.coach_intents[0].tactical_branch = TacticalBranch::None;
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::InitiatingAction
        );
        assert_eq!(engine.state.play_phase_idx[0], 0);
        assert_eq!(
            engine.intent.play_status[0],
            crate::intent_state::PlayStatus::Executing
        );

        // 2. Screen engaged with single defender -> PnrAttackDownhill
        engine.player_harnesses[0].belief.actors[4].action_cue =
            crate::enums::PlayerActionState::SetScreen as u8;
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrAttackDownhill
        );
        assert_eq!(engine.state.play_phase_idx[0], 1);
        assert_eq!(
            engine.intent.play_status[0],
            crate::intent_state::PlayStatus::AdvantageCreated
        );

        // 3. COI1 TLV roundtrip preserves tactical_branch
        let mut coi_buf = Vec::new();
        crate::engine::l3_cognition::harness::write_coi1_tlv(&engine.coach_intents, &mut coi_buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&coi_buf);
        let dec = crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r)
            .unwrap()
            .unwrap();
        assert_eq!(dec[0].tactical_branch, TacticalBranch::PnrAttackDownhill);

        // 4a. Screener's defender trailing behind screener (not pinching handler) must NOT false-trigger Blitz
        engine.coach_intents[0].tactical_branch = TacticalBranch::InitiatingAction;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.player_harnesses[0].belief.actors[9].active = true;
        engine.player_harnesses[0].belief.actors[9].pos_xy = [6.8, 1.5];
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrAttackDownhill
        );

        // 4b. True Blitz (2 defenders tightly pinching handler) -> PnrShortRollEscape
        engine.coach_intents[0].tactical_branch = TacticalBranch::InitiatingAction;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.player_harnesses[0].belief.actors[9].pos_xy = [5.8, -1.0];
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrShortRollEscape
        );

        // 5. Switch cue during InitiatingAction -> PnrPunishSwitch
        engine.coach_intents[0].tactical_branch = TacticalBranch::InitiatingAction;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.player_harnesses[0].belief.actors[9].pos_xy = [10.0, 4.0];
        engine.player_harnesses[0].belief.actors[5].signal_cue = crate::PublicCue::SwitchCall as u8;
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrPunishSwitch
        );

        // 6. Drop defender in paint during InitiatingAction -> PnrPunishDrop
        engine.coach_intents[0].tactical_branch = TacticalBranch::InitiatingAction;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.player_harnesses[0].belief.actors[5].signal_cue = 0;
        let rim = engine
            .geom
            .rim_xy(crate::rules::attack_direction(engine.state.quarter, 0));
        engine.player_harnesses[0].belief.actors[9].pos_xy = [rim.0 - 1.5, 0.0];
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrPunishDrop
        );

        // 7. Phase 1 timeout -> Phase 2 SecondarySwingCounter -> timeout -> Phase 0 InitiatingAction
        engine.state.play_phase_elapsed_ds[0] = 40;
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::SecondarySwingCounter
        );
        assert_eq!(engine.state.play_phase_idx[0], 2);
        assert_eq!(
            engine.intent.play_status[0],
            crate::intent_state::PlayStatus::Broken
        );

        // 7b. Phase 2 debounces stale screen on tick 1, then enters Phase 1 once elapsed >= 4
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::SecondarySwingCounter
        );
        assert_eq!(engine.state.play_phase_idx[0], 2);
        engine.state.play_phase_elapsed_ds[0] = 3;
        engine.step_tactical_execution(0);
        assert!(engine.coach_intents[0].tactical_branch.is_pnr_read_phase());
        assert_eq!(engine.state.play_phase_idx[0], 1);

        // 7c. Phase 2 without screen times out back to Phase 0 InitiatingAction
        engine.player_harnesses[0].belief.actors[4].action_cue = 0;
        engine.state.play_phase_idx[0] = 2;
        engine.coach_intents[0].tactical_branch = TacticalBranch::SecondarySwingCounter;
        engine.state.play_phase_elapsed_ds[0] = 25;
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::InitiatingAction
        );
        assert_eq!(engine.state.play_phase_idx[0], 0);

        // 7d. M66.2: PnrShortRollEscape releases to PnrAttackDownhill once ball escapes trap to a non-blitzed teammate
        engine.state.play_phase_idx[0] = 1;
        engine.state.play_phase_elapsed_ds[0] = 4;
        engine.coach_intents[0].tactical_branch = TacticalBranch::PnrShortRollEscape;
        engine.state.sim_tick = 100;
        engine.state.ball.owner_slot = Some(0);
        engine.player_harnesses[0].ball_acquired_tick = 99;
        for d in 5..10 {
            engine.player_harnesses[0].belief.actors[d].pos_xy = [-8.0, -5.0];
        }
        engine.player_harnesses[0].belief.actors[5].pos_xy = [4.2, 0.2];
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::PnrAttackDownhill
        );

        // 8. Late shot clock (<3.2s) clears tactical_branch
        engine.state.shot_clock_ds = Some(28);
        engine.step_tactical_execution(0);
        assert_eq!(
            engine.coach_intents[0].tactical_branch,
            TacticalBranch::None
        );

        // 9. COI1 TLV rejects invalid TacticalBranch tags (8, 255) and decodes legacy 150-byte payload
        assert!(TacticalBranch::try_from_u8(8).is_err());
        assert!(TacticalBranch::try_from_u8(255).is_err());
        let mut legacy_150 = coi_buf[..8 + 150].to_vec();
        legacy_150[4..8].copy_from_slice(&150u32.to_le_bytes());
        let mut r_leg = crate::canonical_le_bytes::CanonicalReader::new(&legacy_150);
        let dec_leg = crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r_leg)
            .unwrap()
            .unwrap();
        assert_eq!(dec_leg[0].tactical_branch, TacticalBranch::None);
        assert_eq!(dec_leg[1].tactical_branch, TacticalBranch::None);

        let mut bad_coi = coi_buf.clone();
        bad_coi[8 + 150] = 8;
        let mut r_bad = crate::canonical_le_bytes::CanonicalReader::new(&bad_coi);
        assert!(crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut r_bad).is_err());
    }
}
