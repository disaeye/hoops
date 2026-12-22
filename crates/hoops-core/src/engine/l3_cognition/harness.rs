//! L3 统一球员认知外壳（PlayerHarness）：定长、Copy、0 堆分配、确定性。
//!
//! 引擎内持有 `[PlayerHarness; 10]`，经由 `PLH1` TLV 纳入 `HSC3` 检查点序列化，
//! 确保任意拍中断恢复与连续仿真 100% 位级一致。

use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};

/// `HSC3` 检查点中的 PlayerHarness TLV 魔数。
pub const PLAYER_HARNESS_TAG: &[u8; 4] = b"PLH1";
/// `HSC3` 检查点中的 CoachIntent TLV 魔数。
pub const COACH_INTENT_TAG: &[u8; 4] = b"COI1";
/// `HSC3` 检查点中的 PlayEfficiencyLedger TLV 魔数。
pub const PLAY_LEDGER_TAG: &[u8; 4] = b"PEL1";

/// 意图中断事件位掩码。
pub mod abort_flags {
    pub const POSSESSION_CHANGED: u16 = 1 << 0;
    pub const BALL_OWNER_CHANGED: u16 = 1 << 1;
    pub const SHOT_RELEASED: u16 = 1 << 2;
    pub const PASS_IN_FLIGHT: u16 = 1 << 3;
    pub const HANDLER_DRIVING: u16 = 1 << 4;
    pub const SCREEN_CONTACT: u16 = 1 << 5;
    pub const DEFENDER_OPENED_LANE: u16 = 1 << 6;
    pub const ARRIVED_TARGET: u16 = 1 << 7;
    pub const SHOT_WINDUP: u16 = 1 << 8;
    pub const SPACE_COMPROMISED: u16 = 1 << 9;
    pub const ALL_LIVE_EVENTS: u16 = 0x03FF;
}

/// 场上公开可见的极简协同身体语言信号（仅在视野锥内刷新，视野外随 `staleness_ticks` 衰减清零）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PublicCue {
    #[default]
    None = 0,
    /// 持球人招手呼唤有球掩护
    CallScreen = 1,
    /// 空位切入者/顺下者/射手举手要球
    CallForBall = 2,
    /// 持球人压低重心突破冲击篮筐
    AttackRim = 3,
    /// 掩护人拆出顺下/假掩护切向篮筐
    SlipOrRoll = 4,
    /// 无球掩护人给射手/队友设无球掩护（Pin-Down / Flare / Split）
    OffBallScreen = 5,
    /// 防守方队友语音呼喊换防（全向声学传播，不限于视野锥）
    SwitchCall = 6,
}

impl PublicCue {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::CallScreen,
            2 => Self::CallForBall,
            3 => Self::AttackRim,
            4 => Self::SlipOrRoll,
            5 => Self::OffBallScreen,
            6 => Self::SwitchCall,
            _ => Self::None,
        }
    }

    /// 是否为场上全向语音呼叫信号（队友在听觉半径内即使背对也能听到）
    #[inline]
    pub const fn is_vocal_call(self) -> bool {
        matches!(self, Self::CallScreen | Self::SwitchCall)
    }
}

/// 单个场上槽位的感知信念（公开物理观测 + 视野新鲜度）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeliefSlot {
    pub pos_xy: [f64; 2],
    pub vel_xy: [f64; 2],
    pub z_m: f64,
    pub vz_m_s: f64,
    pub facing_rad: f64,
    pub staleness_ticks: u16,
    pub visible: bool,
    pub active: bool,
    pub has_ball: bool,
    /// 公开可见的收球态（仅在视野锥内刷新，绝不绕过 WorldBelief 直读对手底层状态）。
    pub dribble_gathered: bool,
    /// 公开可见的动作提示码（对应 `PlayerActionState as u8`）。
    pub action_cue: u8,
    /// 公开可见的极简协同身体语言信号（对应 `PublicCue as u8`，仅视野内刷新、视野外衰减清零）。
    pub signal_cue: u8,
    /// 公开协同信号指向的目标槽位（`0..10`；无特定目标时为 `0xFF`）。
    pub signal_target_slot: u8,
}

impl Default for BeliefSlot {
    fn default() -> Self {
        Self {
            pos_xy: [0.0, 0.0],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: 0.0,
            staleness_ticks: 0,
            visible: false,
            active: false,
            has_ball: false,
            dribble_gathered: false,
            action_cue: 0,
            signal_cue: PublicCue::None as u8,
            signal_target_slot: 0xFF,
        }
    }
}

/// 球体感知信念。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BallBelief {
    pub pos_xy: [f64; 2],
    pub vel_xy: [f64; 2],
    /// 持球人槽位（`0..10`，无持球人时为 `0xFF`）。
    pub owner_slot: u8,
    pub in_flight: bool,
    pub is_shot: bool,
    pub staleness_ticks: u16,
    pub visible: bool,
}

impl Default for BallBelief {
    fn default() -> Self {
        Self {
            pos_xy: [0.0, 0.0],
            vel_xy: [0.0, 0.0],
            owner_slot: 0xFF,
            in_flight: false,
            is_shot: false,
            staleness_ticks: 0,
            visible: false,
        }
    }
}

impl BallBelief {
    /// 传球飞行中的公开可观测水平球速（m/s）；非传球飞行时返回 `0.0`。
    #[inline]
    pub fn pass_flight_speed(&self) -> f64 {
        if self.in_flight && !self.is_shot {
            libm::hypot(self.vel_xy[0], self.vel_xy[1])
        } else {
            0.0
        }
    }

    /// 基于公开物理位置与速度外推传球在 `horizon_s` 秒后的投影落点（不读取任何私有意图）。
    #[inline]
    pub fn projected_pass_xy(&self, horizon_s: f64) -> Option<[f64; 2]> {
        if self.pass_flight_speed() > 1.5 {
            Some([
                self.pos_xy[0] + self.vel_xy[0] * horizon_s,
                self.pos_xy[1] + self.vel_xy[1] * horizon_s,
            ])
        } else {
            None
        }
    }

    /// 纯由公开球体位置/速度与公开队友位置/速度求解物理时空交汇（Time-to-Intercept），
    /// 推断传球目标区域的进攻接球槽位与真实物理交汇点 `(slot, meet_xy)`（0-alloc、零读心、180° 对称）。
    pub fn estimate_pass_receiver_meet_point(
        &self,
        actors: &[BeliefSlot; 10],
        off_idx: usize,
    ) -> Option<(usize, [f64; 2])> {
        let bspd = self.pass_flight_speed();
        if bspd <= 1.5 {
            return None;
        }
        const MIN_T_S: f64 = 0.08;
        const MAX_T_S: f64 = 2.20;
        let bvx = self.vel_xy[0];
        let bvy = self.vel_xy[1];
        let bspd_sq = bvx * bvx + bvy * bvy;
        let mut best: Option<(usize, f64, [f64; 2])> = None;

        for o_pos in 0..5 {
            let o_slot = off_idx * 5 + o_pos;
            let ob = &actors[o_slot];
            if !ob.active {
                continue;
            }
            let dx = ob.pos_xy[0] - self.pos_xy[0];
            let dy = ob.pos_xy[1] - self.pos_xy[1];
            // 排除球后方无法追上传球射线的球员（包括已出手且距离 >= 1.35m 的传球人）
            let cur_along = (dx * bvx + dy * bvy) / bspd;
            let cur_dist = libm::hypot(dx, dy);
            let vel_along_ball = ob.vel_xy[0] * bvx + ob.vel_xy[1] * bvy;
            if (cur_along <= 0.15 && cur_dist < 1.35)
                || (cur_along <= 0.0 && vel_along_ball <= bspd_sq)
            {
                continue;
            }

            // 1) 静态投影最近时刻 t_stat：球飞到接球人当前投影位置的时间
            let t_stat = ((dx * bvx + dy * bvy) / bspd_sq).clamp(MIN_T_S, MAX_T_S);
            let stat_meet = [self.pos_xy[0] + bvx * t_stat, self.pos_xy[1] + bvy * t_stat];
            let stat_miss = libm::hypot(stat_meet[0] - ob.pos_xy[0], stat_meet[1] - ob.pos_xy[1]);

            // 2) 相对运动交汇时刻 t_rel（受限于 t_stat + 0.35s，绝不顺着球速无限外推跑过落点）
            let rvx = bvx - ob.vel_xy[0];
            let rvy = bvy - ob.vel_xy[1];
            let r_sq = rvx * rvx + rvy * rvy;
            let t_rel_cap = (t_stat + 0.35).min(MAX_T_S);
            let t_rel = if r_sq > 1.0e-4 {
                ((dx * rvx + dy * rvy) / r_sq).clamp(MIN_T_S, t_rel_cap)
            } else {
                t_stat
            };
            let rel_meet = [self.pos_xy[0] + bvx * t_rel, self.pos_xy[1] + bvy * t_rel];
            let rel_miss = libm::hypot(
                ob.pos_xy[0] + ob.vel_xy[0] * t_rel - rel_meet[0],
                ob.pos_xy[1] + ob.vel_xy[1] * t_rel - rel_meet[1],
            );
            let rel_chase = libm::hypot(rel_meet[0] - ob.pos_xy[0], rel_meet[1] - ob.pos_xy[1]);

            // 若球射线本身已经直指接球人当前位置（stat_miss <= 1.2m），优先稳站/微调至 stat_meet，
            // 仅当存在明显提前量斜传（stat_miss > 1.2m）时启用有界的 t_rel 迎球交汇点
            let (t_star, meet_xy, miss_d, chase_d) = if stat_miss <= 1.20 {
                (t_stat, stat_meet, stat_miss, stat_miss)
            } else if rel_miss < stat_miss {
                (t_rel, rel_meet, rel_miss, rel_chase)
            } else {
                (t_stat, stat_meet, stat_miss, stat_miss)
            };

            // 物理可达包络校验：接球人在 t_star 时间内必须有能力抵达交汇点，且轨迹偏差在合理提前量窗内
            let max_reach_d = 1.35 + 7.2 * t_star;
            let max_miss_d = 2.60 + 1.65 * t_star;
            if chase_d <= max_reach_d && miss_d <= max_miss_d {
                let score = miss_d * 2.2 + chase_d * 0.28 + t_star * 0.35;
                if best.is_none_or(|(_, bs, _)| score < bs) {
                    best = Some((o_slot, score, meet_xy));
                }
            }
        }
        best.map(|(s, _, xy)| (s, xy))
    }
}

/// 单个球员的局部世界信念（基于视野锥更新，视野外按速度外推并递增 `staleness_ticks`）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WorldBelief {
    pub actors: [BeliefSlot; 10],
    pub ball: BallBelief,
    pub last_update_tick: u32,
}

/// 轻量级跨回合 EMA 经验记忆（严格仅由公开可见的场上事件更新）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameMemory {
    /// 对手防挡拆绕下倾向 EMA `[0.0, 1.0]`
    pub opp_pnr_under_ema: f32,
    /// 对手防挡拆换防倾向 EMA `[0.0, 1.0]`
    pub opp_pnr_switch_ema: f32,
    /// 自身持球遭遇夹击频率 EMA `[0.0, 1.0]`
    pub double_team_freq_ema: f32,
    /// 对手 5 个场上槽位的外线投篮热度 EMA `[0.0, 1.0]`（0.5 为中性）
    pub shooter_hot_ema: [f32; 15],
    /// 犯规麻烦谨慎度 `[0.0, 1.0]`
    pub foul_trouble_caution: f32,
    /// 自身外线手感 EMA `[0.0, 1.0]`（0.5 为中性）
    pub own_shot_rhythm_ema: f32,
    /// 连续遭遇防挡拆绕下次数（按挡拆事件/回合去重）
    pub pnr_under_streak: u8,
    /// 上次记录挡拆防守观察的回合 ID（用于事件级去重，防止 10Hz 逐拍重复累加）
    pub last_pnr_obs_possession_id: u32,
    /// 上次记录挡拆防守观察的拍号
    pub last_pnr_obs_tick: u32,
}

impl Default for GameMemory {
    fn default() -> Self {
        Self {
            opp_pnr_under_ema: 0.25,
            opp_pnr_switch_ema: 0.20,
            double_team_freq_ema: 0.10,
            shooter_hot_ema: [0.50; 15],
            foul_trouble_caution: 0.0,
            own_shot_rhythm_ema: 0.50,
            pnr_under_streak: 0,
            last_pnr_obs_possession_id: u32::MAX,
            last_pnr_obs_tick: 0,
        }
    }
}

/// 全队 10 人统一的持续意图枚举（覆盖持球、无球与防守）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum IntentKind {
    // --- 持球意图 (0..=5) ---
    Shoot = 0,
    Drive = 1,
    Pass = 2,
    PostUp = 3,
    CallScreen = 4,
    #[default]
    Hold = 5,

    // --- 无球意图 (6..=12) ---
    Cut = 6,
    PopOut = 7,
    SetScreen = 8,
    Relocate = 9,
    CrashBoard = 10,
    TransitionBack = 11,
    HoldSpace = 12,

    // --- 防守意图 (13..=22) ---
    GuardBall = 13,
    ContestShot = 14,
    HelpRim = 15,
    StuntRecover = 16,
    RotateCloseout = 17,
    SwitchAssign = 18,
    FightOverScreen = 19,
    GoUnderScreen = 20,
    BoxOut = 21,
    DenyPass = 22,
}

impl IntentKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Shoot),
            1 => Some(Self::Drive),
            2 => Some(Self::Pass),
            3 => Some(Self::PostUp),
            4 => Some(Self::CallScreen),
            5 => Some(Self::Hold),
            6 => Some(Self::Cut),
            7 => Some(Self::PopOut),
            8 => Some(Self::SetScreen),
            9 => Some(Self::Relocate),
            10 => Some(Self::CrashBoard),
            11 => Some(Self::TransitionBack),
            12 => Some(Self::HoldSpace),
            13 => Some(Self::GuardBall),
            14 => Some(Self::ContestShot),
            15 => Some(Self::HelpRim),
            16 => Some(Self::StuntRecover),
            17 => Some(Self::RotateCloseout),
            18 => Some(Self::SwitchAssign),
            19 => Some(Self::FightOverScreen),
            20 => Some(Self::GoUnderScreen),
            21 => Some(Self::BoxOut),
            22 => Some(Self::DenyPass),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shoot => "shoot",
            Self::Drive => "drive",
            Self::Pass => "pass",
            Self::PostUp => "post_up",
            Self::CallScreen => "call_screen",
            Self::Hold => "hold",
            Self::Cut => "cut",
            Self::PopOut => "pop_out",
            Self::SetScreen => "set_screen",
            Self::Relocate => "relocate",
            Self::CrashBoard => "crash_board",
            Self::TransitionBack => "transition_back",
            Self::HoldSpace => "hold_space",
            Self::GuardBall => "guard_ball",
            Self::ContestShot => "contest_shot",
            Self::HelpRim => "help_rim",
            Self::StuntRecover => "stunt_recover",
            Self::RotateCloseout => "rotate_closeout",
            Self::SwitchAssign => "switch_assign",
            Self::FightOverScreen => "fight_over_screen",
            Self::GoUnderScreen => "go_under_screen",
            Self::BoxOut => "box_out",
            Self::DenyPass => "deny_pass",
        }
    }

    pub const fn is_on_ball(self) -> bool {
        (self as u8) <= 5
    }

    pub const fn is_off_ball(self) -> bool {
        let v = self as u8;
        v >= 6 && v <= 12
    }

    pub const fn is_defense(self) -> bool {
        (self as u8) >= 13
    }

    /// 是否为非驻守型移动目标意图（提前抵达目标点后允许提前解锁重评，避免原地锁死）。
    pub const fn is_movement_target_intent(self) -> bool {
        matches!(
            self,
            Self::Drive
                | Self::Cut
                | Self::PopOut
                | Self::Relocate
                | Self::TransitionBack
                | Self::RotateCloseout
                | Self::FightOverScreen
                | Self::GoUnderScreen
                | Self::StuntRecover
                | Self::HelpRim
        )
    }
}

/// 单个球员当前锁定的持续意图（含承诺拍数、已执行拍数与前提中止掩码）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveIntent {
    pub kind: IntentKind,
    /// 目标槽位（`0..10`；无特定目标时为 `0xFF`）
    pub target_slot: u8,
    /// 锚定的空间目标坐标（米）
    pub target_xy: [f64; 2],
    /// 承诺维持拍数（用于切换迟滞）
    pub commit_ticks: u8,
    /// 当前意图已持续拍数
    pub elapsed_ticks: u8,
    /// 选定时的综合效用分
    pub utility: f32,
    /// 启动拍号
    pub start_tick: u32,
    /// 中断事件位掩码（`abort_flags::*`）
    pub abort_mask: u16,
    /// 当前意图是否已触发过一次 ARRIVED_TARGET 上升沿信号（防每拍重复清零 commit_ticks）
    pub action_engaged: bool,
}

impl Default for ActiveIntent {
    fn default() -> Self {
        Self {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: [0.0, 0.0],
            commit_ticks: 0,
            elapsed_ticks: 0,
            utility: 0.0,
            start_tick: 0,
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
            action_engaged: false,
        }
    }
}

/// L1 运动学消费的统一速度模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum SpeedMode {
    #[default]
    Idle = 0,
    HoldGround = 1,
    Jog = 2,
    DefSlide = 3,
    Closeout = 4,
    Sprint = 5,
}

impl SpeedMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Idle),
            1 => Some(Self::HoldGround),
            2 => Some(Self::Jog),
            3 => Some(Self::DefSlide),
            4 => Some(Self::Closeout),
            5 => Some(Self::Sprint),
            _ => None,
        }
    }

    pub const fn tempo_scale(self) -> f64 {
        match self {
            Self::Idle | Self::HoldGround => 0.0,
            Self::Jog => 0.40,
            Self::DefSlide => 0.70,
            Self::Closeout => 0.86,
            Self::Sprint => 1.0,
        }
    }

    pub const fn default_action(self) -> PlayerActionState {
        match self {
            Self::Idle | Self::HoldGround => PlayerActionState::Idle,
            Self::Jog => PlayerActionState::Jog,
            Self::DefSlide => PlayerActionState::DefSlide,
            Self::Closeout => PlayerActionState::Closeout,
            Self::Sprint => PlayerActionState::Sprint,
        }
    }
}

/// 统一输出给 L1 运动学的单一控制指令（彻底取代双轨混合）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotorCommand {
    pub target_xy: [f64; 2],
    pub speed_mode: SpeedMode,
    pub facing_rad: f64,
    pub active: bool,
    /// 可选覆盖动作态（例如 `SetScreen`、`Drive`、`PostBackdown`、`NavScreen`）
    pub action_override: Option<PlayerActionState>,
    /// 是否正在稳步设掩护（供 L1 `screens.rs` 与 CCD 物理阻挡识别）
    pub holding_screen: bool,
    /// 是否正在冲抢前场篮板（供 L1 投篮飞行期运动学消费，零直读 L3 `intent`）
    pub crash_board: bool,
    /// 是否豁免 L1 队友避让（例如掩护人跑位设掩护阶段，供 L1 消费，零直读 L3 `intent`）
    pub avoidance_exempt: bool,
}

impl Default for MotorCommand {
    fn default() -> Self {
        Self {
            target_xy: [0.0, 0.0],
            speed_mode: SpeedMode::Idle,
            facing_rad: 0.0,
            active: false,
            action_override: None,
            holding_screen: false,
            crash_board: false,
            avoidance_exempt: false,
        }
    }
}

/// 单个场上球员的统一认知与执行外壳（`Copy`、定长、0 堆分配）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHarness {
    /// 当前槽位绑定的花名册索引（换人时检测变化并重置槽位瞬态）
    pub roster_idx: u8,
    pub belief: WorldBelief,
    pub memory: GameMemory,
    pub intent: ActiveIntent,
    pub motor: MotorCommand,
    /// 下次常规认知评估拍号（遵循 `CognitiveBounds` 异步节拍）
    pub next_decision_tick: u32,
    /// 记录上次所属回合，用于回合切换清理瞬态意图
    pub last_possession_id: u32,
    /// 上一拍突破通道是否已打开（用于 DEFENDER_OPENED_LANE 上升沿门控，避免常规放投时每拍触发）
    pub lane_was_open: bool,
    /// 上一拍防守壳层角色（`ShellRole as u8`，无历史时为 `0xFF`），用于跨拍迟滞防角色抖动
    pub prev_shell_role: u8,
    /// 持球突破连续遭遇身体阻滞停顿拍数（用于驱动突停再决策或逼停合球）
    pub drive_stall_ticks: u8,
    /// 上次结束设掩护的拍号（用于单人掩护冷却，支持单回合多次掩护/二次挡拆）
    pub last_screen_end_tick: u32,
    /// 自身本体感觉记录的本次获得球权拍号（接球/抢板/抢断/跳球/发球时刷新，用于真实持球计时）
    pub ball_acquired_tick: u32,
    /// 最近一次已提交换防所涉及的进攻双人槽位位掩码 `(1 << off_a) | (1 << off_b)`（用于阻止同一次挡拆跨拍反复换回）
    pub last_switch_pair_mask: u8,
    /// 最近一次已提交换防的拍号
    pub last_switch_tick: u32,
    /// 本回合是否已执行真实无球预换防（Pre-Switch），供 L2 挡拆审计准确记录
    pub pre_switch_committed: bool,
}

impl Default for PlayerHarness {
    fn default() -> Self {
        Self {
            roster_idx: ROSTER_IDX_NONE,
            belief: WorldBelief::default(),
            memory: GameMemory::default(),
            intent: ActiveIntent::default(),
            motor: MotorCommand::default(),
            next_decision_tick: 0,
            last_possession_id: 0,
            lane_was_open: true,
            prev_shell_role: 0xFF,
            drive_stall_ticks: 0,
            last_screen_end_tick: 0,
            ball_acquired_tick: 0,
            last_switch_pair_mask: 0,
            last_switch_tick: 0,
            pre_switch_committed: false,
        }
    }
}

impl PlayerHarness {
    /// 换人或开局时重置该槽位。
    pub fn reset_for_roster(&mut self, roster_idx: u8, possession_id: u32) {
        *self = Self {
            roster_idx,
            last_possession_id: possession_id,
            ..Self::default()
        };
    }

    /// 新回合开始时清空瞬态意图、运动指令与过期 `WorldBelief`（避免发球瞬移后视野外槽位沿用旧回合坐标外推），保留跨回合 `GameMemory`。
    pub fn reset_for_new_possession(&mut self, possession_id: u32, current_tick: u32) {
        self.belief = WorldBelief::default();
        self.intent = ActiveIntent {
            start_tick: current_tick,
            ..ActiveIntent::default()
        };
        self.motor = MotorCommand::default();
        self.next_decision_tick = current_tick;
        self.last_possession_id = possession_id;
        self.lane_was_open = true;
        self.prev_shell_role = 0xFF;
        self.drive_stall_ticks = 0;
        self.last_screen_end_tick = 0;
        self.ball_acquired_tick = current_tick;
        self.last_switch_pair_mask = 0;
        self.last_switch_tick = 0;
        self.pre_switch_committed = false;
    }
}

// ============================================================================
// `PLH1` TLV 紧凑确定性编解码（用于 `HSC3` 检查点位级一致）
// ============================================================================

fn write_f32_le(v: f32, out: &mut Vec<u8>) {
    let bits = if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    };
    out.extend_from_slice(&bits.to_le_bytes());
}

fn read_f32_le(r: &mut CanonicalReader<'_>) -> Result<f32, DecodeError> {
    let b = r.read_bytes(4)?;
    let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if !v.is_finite() {
        return Err(DecodeError::NonFiniteValue);
    }
    Ok(v)
}

fn write_belief_slot(s: &BeliefSlot, out: &mut Vec<u8>) {
    s.pos_xy.write_canonical_le(out);
    s.vel_xy.write_canonical_le(out);
    s.z_m.write_canonical_le(out);
    s.vz_m_s.write_canonical_le(out);
    s.facing_rad.write_canonical_le(out);
    s.staleness_ticks.write_canonical_le(out);
    let flags = u8::from(s.visible)
        | (u8::from(s.active) << 1)
        | (u8::from(s.has_ball) << 2)
        | (u8::from(s.dribble_gathered) << 3);
    flags.write_canonical_le(out);
    s.action_cue.write_canonical_le(out);
    s.signal_cue.write_canonical_le(out);
    s.signal_target_slot.write_canonical_le(out);
}

fn read_belief_slot(r: &mut CanonicalReader<'_>) -> Result<BeliefSlot, DecodeError> {
    let pos_xy = <[f64; 2]>::read_canonical_le(r)?;
    let vel_xy = <[f64; 2]>::read_canonical_le(r)?;
    let z_m = f64::read_canonical_le(r)?;
    let vz_m_s = f64::read_canonical_le(r)?;
    let facing_rad = f64::read_canonical_le(r)?;
    let staleness_ticks = u16::read_canonical_le(r)?;
    let flags = u8::read_canonical_le(r)?;
    let action_cue = u8::read_canonical_le(r)?;
    let signal_cue = u8::read_canonical_le(r)?;
    let signal_target_slot = u8::read_canonical_le(r)?;
    Ok(BeliefSlot {
        pos_xy,
        vel_xy,
        z_m,
        vz_m_s,
        facing_rad,
        staleness_ticks,
        visible: (flags & 1) != 0,
        active: (flags & 2) != 0,
        has_ball: (flags & 4) != 0,
        dribble_gathered: (flags & 8) != 0,
        action_cue,
        signal_cue,
        signal_target_slot,
    })
}

fn write_player_harness(h: &PlayerHarness, out: &mut Vec<u8>) {
    h.roster_idx.write_canonical_le(out);
    // WorldBelief
    for slot in &h.belief.actors {
        write_belief_slot(slot, out);
    }
    h.belief.ball.pos_xy.write_canonical_le(out);
    h.belief.ball.vel_xy.write_canonical_le(out);
    h.belief.ball.owner_slot.write_canonical_le(out);
    let ball_flags = u8::from(h.belief.ball.in_flight)
        | (u8::from(h.belief.ball.is_shot) << 1)
        | (u8::from(h.belief.ball.visible) << 2);
    ball_flags.write_canonical_le(out);
    h.belief.ball.staleness_ticks.write_canonical_le(out);
    h.belief.last_update_tick.write_canonical_le(out);
    // GameMemory
    write_f32_le(h.memory.opp_pnr_under_ema, out);
    write_f32_le(h.memory.opp_pnr_switch_ema, out);
    write_f32_le(h.memory.double_team_freq_ema, out);
    for &hot in &h.memory.shooter_hot_ema {
        write_f32_le(hot, out);
    }
    write_f32_le(h.memory.foul_trouble_caution, out);
    write_f32_le(h.memory.own_shot_rhythm_ema, out);
    h.memory.pnr_under_streak.write_canonical_le(out);
    h.memory.last_pnr_obs_possession_id.write_canonical_le(out);
    h.memory.last_pnr_obs_tick.write_canonical_le(out);
    // ActiveIntent
    (h.intent.kind as u8).write_canonical_le(out);
    h.intent.target_slot.write_canonical_le(out);
    h.intent.target_xy.write_canonical_le(out);
    h.intent.commit_ticks.write_canonical_le(out);
    h.intent.elapsed_ticks.write_canonical_le(out);
    write_f32_le(h.intent.utility, out);
    h.intent.start_tick.write_canonical_le(out);
    h.intent.abort_mask.write_canonical_le(out);
    // MotorCommand
    h.motor.target_xy.write_canonical_le(out);
    (h.motor.speed_mode as u8).write_canonical_le(out);
    h.motor.facing_rad.write_canonical_le(out);
    let motor_flags = u8::from(h.motor.active)
        | (u8::from(h.motor.holding_screen) << 1)
        | (u8::from(h.motor.crash_board) << 2)
        | (u8::from(h.motor.avoidance_exempt) << 3)
        | (u8::from(h.intent.action_engaged) << 4)
        | (u8::from(h.lane_was_open) << 5)
        | (u8::from(h.pre_switch_committed) << 6);
    motor_flags.write_canonical_le(out);
    h.motor
        .action_override
        .map(|a| a as u8)
        .write_canonical_le(out);
    // Clocks & transient timers
    h.next_decision_tick.write_canonical_le(out);
    h.last_possession_id.write_canonical_le(out);
    h.prev_shell_role.write_canonical_le(out);
    h.drive_stall_ticks.write_canonical_le(out);
    h.last_screen_end_tick.write_canonical_le(out);
    h.ball_acquired_tick.write_canonical_le(out);
}

fn read_player_harness(r: &mut CanonicalReader<'_>) -> Result<PlayerHarness, DecodeError> {
    let roster_idx = u8::read_canonical_le(r)?;
    let mut actors = [BeliefSlot::default(); 10];
    for slot in &mut actors {
        *slot = read_belief_slot(r)?;
    }
    let ball_pos_xy = <[f64; 2]>::read_canonical_le(r)?;
    let ball_vel_xy = <[f64; 2]>::read_canonical_le(r)?;
    let ball_owner_slot = u8::read_canonical_le(r)?;
    let ball_flags = u8::read_canonical_le(r)?;
    let ball_staleness = u16::read_canonical_le(r)?;
    let last_update_tick = u32::read_canonical_le(r)?;

    let opp_pnr_under_ema = read_f32_le(r)?;
    let opp_pnr_switch_ema = read_f32_le(r)?;
    let double_team_freq_ema = read_f32_le(r)?;
    let mut shooter_hot_ema = [0.5f32; 15];
    for hot in &mut shooter_hot_ema {
        *hot = read_f32_le(r)?;
    }
    let foul_trouble_caution = read_f32_le(r)?;
    let own_shot_rhythm_ema = read_f32_le(r)?;
    let pnr_under_streak = u8::read_canonical_le(r)?;
    let last_pnr_obs_possession_id = u32::read_canonical_le(r)?;
    let last_pnr_obs_tick = u32::read_canonical_le(r)?;

    let kind_raw = u8::read_canonical_le(r)?;
    let kind = IntentKind::from_u8(kind_raw).ok_or(DecodeError::InvalidFieldValue {
        field: "plh1.intent.kind",
    })?;
    let target_slot = u8::read_canonical_le(r)?;
    let intent_target_xy = <[f64; 2]>::read_canonical_le(r)?;
    let commit_ticks = u8::read_canonical_le(r)?;
    let elapsed_ticks = u8::read_canonical_le(r)?;
    let utility = read_f32_le(r)?;
    let start_tick = u32::read_canonical_le(r)?;
    let abort_mask = u16::read_canonical_le(r)?;

    let motor_target_xy = <[f64; 2]>::read_canonical_le(r)?;
    let speed_raw = u8::read_canonical_le(r)?;
    let speed_mode = SpeedMode::from_u8(speed_raw).ok_or(DecodeError::InvalidFieldValue {
        field: "plh1.motor.speed_mode",
    })?;
    let facing_rad = f64::read_canonical_le(r)?;
    let motor_flags = u8::read_canonical_le(r)?;
    let action_override = match Option::<u8>::read_canonical_le(r)? {
        None => None,
        Some(raw) => {
            let act = PlayerActionState::from_u8(raw).ok_or(DecodeError::InvalidFieldValue {
                field: "plh1.motor.action_override",
            })?;
            Some(act)
        }
    };
    let next_decision_tick = u32::read_canonical_le(r)?;
    let last_possession_id = u32::read_canonical_le(r)?;
    let prev_shell_role = u8::read_canonical_le(r)?;
    let drive_stall_ticks = u8::read_canonical_le(r)?;
    let last_screen_end_tick = u32::read_canonical_le(r)?;
    let ball_acquired_tick = u32::read_canonical_le(r)?;

    Ok(PlayerHarness {
        roster_idx,
        belief: WorldBelief {
            actors,
            ball: BallBelief {
                pos_xy: ball_pos_xy,
                vel_xy: ball_vel_xy,
                owner_slot: ball_owner_slot,
                in_flight: (ball_flags & 1) != 0,
                is_shot: (ball_flags & 2) != 0,
                staleness_ticks: ball_staleness,
                visible: (ball_flags & 4) != 0,
            },
            last_update_tick,
        },
        memory: GameMemory {
            opp_pnr_under_ema,
            opp_pnr_switch_ema,
            double_team_freq_ema,
            shooter_hot_ema,
            foul_trouble_caution,
            own_shot_rhythm_ema,
            pnr_under_streak,
            last_pnr_obs_possession_id,
            last_pnr_obs_tick,
        },
        intent: ActiveIntent {
            kind,
            target_slot,
            target_xy: intent_target_xy,
            commit_ticks,
            elapsed_ticks,
            utility,
            start_tick,
            abort_mask,
            action_engaged: (motor_flags & 16) != 0,
        },
        motor: MotorCommand {
            target_xy: motor_target_xy,
            speed_mode,
            facing_rad,
            active: (motor_flags & 1) != 0,
            action_override,
            holding_screen: (motor_flags & 2) != 0,
            crash_board: (motor_flags & 4) != 0,
            avoidance_exempt: (motor_flags & 8) != 0,
        },
        next_decision_tick,
        last_possession_id,
        lane_was_open: (motor_flags & 32) != 0,
        prev_shell_role,
        drive_stall_ticks,
        last_screen_end_tick,
        ball_acquired_tick,
        last_switch_pair_mask: 0,
        last_switch_tick: 0,
        pre_switch_committed: (motor_flags & 64) != 0,
    })
}

/// 将 `[PlayerHarness; 10]` 编码为 `PLH1` TLV（Tag 4B + Len 4B + Payload）。
pub(crate) fn write_plh1_tlv(harnesses: &[PlayerHarness; 10], out: &mut Vec<u8>) {
    out.extend_from_slice(PLAYER_HARNESS_TAG);
    let len_pos = out.len();
    0u32.write_canonical_le(out);
    let payload_start = out.len();
    for h in harnesses {
        write_player_harness(h, out);
    }
    // 尾部扩展字段（向后兼容历史 PLH1 快照）
    for h in harnesses {
        h.prev_shell_role.write_canonical_le(out);
        h.drive_stall_ticks.write_canonical_le(out);
        h.last_screen_end_tick.write_canonical_le(out);
    }
    // M60 换防幂等冷却扩展字段（向后兼容旧 PLH1 快照）
    for h in harnesses {
        h.last_switch_pair_mask.write_canonical_le(out);
        h.last_switch_tick.write_canonical_le(out);
    }
    let payload_len = (out.len() - payload_start) as u32;
    out[len_pos..len_pos + 4].copy_from_slice(&payload_len.to_le_bytes());
}

/// 若流中存在 `PLH1` TLV，则解码并返回 `[PlayerHarness; 10]`；缺失时返回 `Ok(None)` 以兼容历史快照。
pub(crate) fn read_plh1_tlv_opt(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<[PlayerHarness; 10]>, DecodeError> {
    if r.remaining() < 4 {
        return Ok(None);
    }
    let Some(peek) = r.peek_bytes(4) else {
        return Ok(None);
    };
    if peek != PLAYER_HARNESS_TAG {
        return Ok(None);
    }
    let _ = r.read_bytes(4)?;
    let len = u32::read_canonical_le(r)? as usize;
    let payload = r.read_bytes(len)?;
    let mut sub = CanonicalReader::new(payload);
    let mut harnesses = [PlayerHarness::default(); 10];
    for h in &mut harnesses {
        *h = read_player_harness(&mut sub)?;
    }
    if sub.remaining() > 0 {
        for h in &mut harnesses {
            h.prev_shell_role = u8::read_canonical_le(&mut sub)?;
            h.drive_stall_ticks = u8::read_canonical_le(&mut sub)?;
            h.last_screen_end_tick = u32::read_canonical_le(&mut sub)?;
        }
    }
    if sub.remaining() > 0 {
        for h in &mut harnesses {
            h.last_switch_pair_mask = u8::read_canonical_le(&mut sub)?;
            h.last_switch_tick = u32::read_canonical_le(&mut sub)?;
        }
    }
    sub.ensure_eof()?;
    Ok(Some(harnesses))
}

/// 将 `[CoachIntent; 2]` 编码为 `COI1` TLV（确保检查点恢复时保留外部/回合 CoachIntent 覆盖）。
pub(crate) fn write_coi1_tlv(intents: &[crate::CoachIntent; 2], out: &mut Vec<u8>) {
    out.extend_from_slice(COACH_INTENT_TAG);
    let len_pos = out.len();
    0u32.write_canonical_le(out);
    let payload_start = out.len();
    for ci in intents {
        write_f32_le(ci.spacing_bias, out);
        write_f32_le(ci.screen_bias, out);
        write_f32_le(ci.pace_bias, out);
        write_f32_le(ci.star_usage_bias, out);
        write_f32_le(ci.paint_attack_bias, out);
        ci.preferred_handler_slot.write_canonical_le(out);
        write_f32_le(ci.rim_protect_priority, out);
        write_f32_le(ci.pnr_drop_bias, out);
        write_f32_le(ci.pnr_switch_bias, out);
        write_f32_le(ci.pnr_blitz_bias, out);
        write_f32_le(ci.perimeter_pressure, out);
        write_f32_le(ci.help_aggressiveness, out);
    }
    for ci in intents {
        ci.play_concept.as_u8().write_canonical_le(out);
    }
    for ci in intents {
        for &role in &ci.slot_roles {
            role.as_u8().write_canonical_le(out);
        }
    }
    for ci in intents {
        for &role in &ci.def_roles {
            role.as_u8().write_canonical_le(out);
        }
    }
    // M61 战术契约正交字段扩展（向后兼容历史 COI1 快照）
    for ci in intents {
        ci.gameplan_idx.write_canonical_le(out);
        ci.shell_structure.as_u8().write_canonical_le(out);
        ci.ball_pressure_zone.as_u8().write_canonical_le(out);
        write_f32_le(ci.switch_max_height_diff_cm, out);
        write_f32_le(ci.pre_switch_trigger_radius_m, out);
        let flags = u8::from(ci.pre_switch_enabled)
            | (u8::from(ci.scram_switch_enabled) << 1)
            | (u8::from(ci.peel_switch_enabled) << 2);
        flags.write_canonical_le(out);
    }
    // M65.2: zone_roles + press_scheme 扩展（向后兼容历史 COI1 快照）
    for ci in intents {
        ci.zone_roles.write_canonical_le(out);
        ci.press_scheme.as_u8().write_canonical_le(out);
    }
    // M66: tactical_branch 扩展（向后兼容 150-byte COI1 快照）
    for ci in intents {
        ci.tactical_branch.as_u8().write_canonical_le(out);
    }
    let payload_len = (out.len() - payload_start) as u32;
    out[len_pos..len_pos + 4].copy_from_slice(&payload_len.to_le_bytes());
}

/// 若流中存在 `COI1` TLV，则解码并返回 `[CoachIntent; 2]`；缺失时返回 `Ok(None)` 兼容历史快照。
pub(crate) fn read_coi1_tlv_opt(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<[crate::CoachIntent; 2]>, DecodeError> {
    if r.remaining() < 4 {
        return Ok(None);
    }
    let Some(peek) = r.peek_bytes(4) else {
        return Ok(None);
    };
    if peek != COACH_INTENT_TAG {
        return Ok(None);
    }
    let _ = r.read_bytes(4)?;
    let len = u32::read_canonical_le(r)? as usize;
    let payload = r.read_bytes(len)?;
    let mut sub = CanonicalReader::new(payload);
    let mut intents = [crate::CoachIntent::default(); 2];
    for ci in &mut intents {
        ci.spacing_bias = read_f32_le(&mut sub)?;
        ci.screen_bias = read_f32_le(&mut sub)?;
        ci.pace_bias = read_f32_le(&mut sub)?;
        ci.star_usage_bias = read_f32_le(&mut sub)?;
        ci.paint_attack_bias = read_f32_le(&mut sub)?;
        ci.preferred_handler_slot = u8::read_canonical_le(&mut sub)?;
        ci.rim_protect_priority = read_f32_le(&mut sub)?;
        ci.pnr_drop_bias = read_f32_le(&mut sub)?;
        ci.pnr_switch_bias = read_f32_le(&mut sub)?;
        ci.pnr_blitz_bias = read_f32_le(&mut sub)?;
        ci.perimeter_pressure = read_f32_le(&mut sub)?;
        ci.help_aggressiveness = read_f32_le(&mut sub)?;
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            ci.play_concept = crate::PlayConcept::try_from_u8(u8::read_canonical_le(&mut sub)?)?;
        }
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            for role in &mut ci.slot_roles {
                *role = crate::OffensiveRole::try_from_u8(u8::read_canonical_le(&mut sub)?)?;
            }
        }
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            for role in &mut ci.def_roles {
                *role = crate::DefensiveRole::try_from_u8(u8::read_canonical_le(&mut sub)?)?;
            }
        }
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            ci.gameplan_idx = u16::read_canonical_le(&mut sub)?;
            ci.shell_structure =
                crate::engine::l4_coach::coach_intent::DefensiveShellStructure::try_from_u8(
                    u8::read_canonical_le(&mut sub)?,
                )?;
            ci.ball_pressure_zone =
                crate::engine::l4_coach::coach_intent::BallPressureZone::try_from_u8(
                    u8::read_canonical_le(&mut sub)?,
                )?;
            ci.switch_max_height_diff_cm = read_f32_le(&mut sub)?;
            ci.pre_switch_trigger_radius_m = read_f32_le(&mut sub)?;
            let flags = u8::read_canonical_le(&mut sub)?;
            if (flags & !0x07) != 0 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "coi1.contract_flags",
                });
            }
            ci.pre_switch_enabled = (flags & 1) != 0;
            ci.scram_switch_enabled = (flags & 2) != 0;
            ci.peel_switch_enabled = (flags & 4) != 0;
        }
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            ci.zone_roles = <[u8; 5]>::read_canonical_le(&mut sub)?;
            ci.press_scheme = crate::engine::l4_coach::coach_intent::PressScheme::try_from_u8(
                u8::read_canonical_le(&mut sub)?,
            )?;
        }
    }
    if sub.remaining() > 0 {
        for ci in &mut intents {
            ci.tactical_branch =
                crate::engine::l4_coach::coach_intent::TacticalBranch::try_from_u8(
                    u8::read_canonical_le(&mut sub)?,
                )?;
        }
    }
    sub.ensure_eof()?;
    Ok(Some(intents))
}

/// 将 `[PlayEfficiencyLedger; 2]` 编码为 `PEL1` TLV（确保检查点恢复时本场战术效率账本与 ATO 状态逐字节一致）。
pub(crate) fn write_pel1_tlv(ledgers: &[crate::PlayEfficiencyLedger; 2], out: &mut Vec<u8>) {
    out.extend_from_slice(PLAY_LEDGER_TAG);
    let len_pos = out.len();
    0u32.write_canonical_le(out);
    let payload_start = out.len();
    for l in ledgers {
        l.attempts.write_canonical_le(out);
        l.points.write_canonical_le(out);
        l.last_concept.as_u8().write_canonical_le(out);
        l.consecutive_same.write_canonical_le(out);
        l.last_possession_id.write_canonical_le(out);
        l.last_possession_score.write_canonical_le(out);
        l.ato_pending.write_canonical_le(out);
    }
    for l in ledgers {
        l.last_adaptation_possession_id.write_canonical_le(out);
    }
    for l in ledgers {
        l.press_override.as_u8().write_canonical_le(out);
    }
    let payload_len = (out.len() - payload_start) as u32;
    out[len_pos..len_pos + 4].copy_from_slice(&payload_len.to_le_bytes());
}

/// 若流中存在 `PEL1` TLV，则解码并返回 `[PlayEfficiencyLedger; 2]`；缺失时返回 `Ok(None)` 兼容历史快照。
pub(crate) fn read_pel1_tlv_opt(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<[crate::PlayEfficiencyLedger; 2]>, DecodeError> {
    if r.remaining() < 4 {
        return Ok(None);
    }
    let Some(peek) = r.peek_bytes(4) else {
        return Ok(None);
    };
    if peek != PLAY_LEDGER_TAG {
        return Ok(None);
    }
    let _ = r.read_bytes(4)?;
    let len = u32::read_canonical_le(r)? as usize;
    let payload = r.read_bytes(len)?;
    let mut sub = CanonicalReader::new(payload);
    let mut ledgers = [crate::PlayEfficiencyLedger::default(); 2];
    for l in &mut ledgers {
        l.attempts = <[u16; crate::PlayConcept::COUNT]>::read_canonical_le(&mut sub)?;
        l.points = <[u16; crate::PlayConcept::COUNT]>::read_canonical_le(&mut sub)?;
        l.last_concept = crate::PlayConcept::try_from_u8(u8::read_canonical_le(&mut sub)?)?;
        l.consecutive_same = u8::read_canonical_le(&mut sub)?;
        l.last_possession_id = u32::read_canonical_le(&mut sub)?;
        l.last_possession_score = u16::read_canonical_le(&mut sub)?;
        l.ato_pending = bool::read_canonical_le(&mut sub)?;
    }
    if sub.remaining() > 0 {
        for l in &mut ledgers {
            l.last_adaptation_possession_id = u32::read_canonical_le(&mut sub)?;
        }
    }
    if sub.remaining() > 0 {
        for l in &mut ledgers {
            l.press_override = crate::engine::l4_coach::coach_intent::PressOverride::try_from_u8(
                u8::read_canonical_le(&mut sub)?,
            )?;
        }
    }
    sub.ensure_eof()?;
    Ok(Some(ledgers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_cue_from_u8_roundtrips_and_defaults_to_none() {
        assert_eq!(PublicCue::from_u8(0), PublicCue::None);
        assert_eq!(PublicCue::from_u8(1), PublicCue::CallScreen);
        assert_eq!(PublicCue::from_u8(2), PublicCue::CallForBall);
        assert_eq!(PublicCue::from_u8(3), PublicCue::AttackRim);
        assert_eq!(PublicCue::from_u8(4), PublicCue::SlipOrRoll);
        assert_eq!(PublicCue::from_u8(5), PublicCue::OffBallScreen);
        assert_eq!(PublicCue::from_u8(6), PublicCue::SwitchCall);
        assert_eq!(PublicCue::from_u8(7), PublicCue::None);
        assert_eq!(PublicCue::from_u8(0xFF), PublicCue::None);
    }

    #[test]
    fn plh1_tlv_roundtrip_preserves_signal_cue_and_target_slot() {
        let mut harnesses = [PlayerHarness::default(); 10];
        harnesses[0].roster_idx = 3;
        harnesses[0].belief.actors[2] = BeliefSlot {
            pos_xy: [6.5, -2.25],
            vel_xy: [1.5, 0.75],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: 0.42,
            staleness_ticks: 2,
            visible: true,
            active: true,
            has_ball: true,
            dribble_gathered: true,
            action_cue: PlayerActionState::Dribble as u8,
            signal_cue: PublicCue::CallScreen as u8,
            signal_target_slot: 4,
        };
        harnesses[5].belief.actors[1] = BeliefSlot {
            pos_xy: [10.0, 1.0],
            vel_xy: [4.0, -0.5],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: -0.2,
            staleness_ticks: 1,
            visible: true,
            active: true,
            has_ball: false,
            dribble_gathered: false,
            action_cue: PlayerActionState::Sprint as u8,
            signal_cue: PublicCue::SlipOrRoll as u8,
            signal_target_slot: 0xFF,
        };

        let mut buf = Vec::new();
        write_plh1_tlv(&harnesses, &mut buf);
        assert_eq!(&buf[..4], PLAYER_HARNESS_TAG);

        let mut reader = CanonicalReader::new(&buf);
        let decoded = read_plh1_tlv_opt(&mut reader)
            .expect("decode plh1")
            .expect("present plh1");
        reader.ensure_eof().expect("eof");
        assert_eq!(decoded, harnesses);
        assert_eq!(
            decoded[0].belief.actors[2].signal_cue,
            PublicCue::CallScreen as u8
        );
        assert_eq!(decoded[0].belief.actors[2].signal_target_slot, 4);
        assert_eq!(
            decoded[5].belief.actors[1].signal_cue,
            PublicCue::SlipOrRoll as u8
        );
        assert_eq!(decoded[5].belief.actors[1].signal_target_slot, 0xFF);
    }

    #[test]
    fn coi1_tlv_decodes_legacy_90_byte_payload_with_default_play_concept() {
        let intents = [
            crate::CoachIntent {
                spacing_bias: 0.72,
                screen_bias: 0.54,
                preferred_handler_slot: 1,
                ..crate::CoachIntent::default()
            },
            crate::CoachIntent {
                rim_protect_priority: 0.81,
                pnr_drop_bias: 0.63,
                preferred_handler_slot: 2,
                ..crate::CoachIntent::default()
            },
        ];
        // Build legacy 90-byte COI1 payload (without trailing play_concept & slot_roles bytes)
        let mut full = Vec::new();
        write_coi1_tlv(&intents, &mut full);
        assert_eq!(full.len(), 8 + 152);
        let mut legacy = Vec::with_capacity(8 + 90);
        legacy.extend_from_slice(COACH_INTENT_TAG);
        90u32.write_canonical_le(&mut legacy);
        legacy.extend_from_slice(&full[8..8 + 90]);

        let mut reader = CanonicalReader::new(&legacy);
        let decoded = read_coi1_tlv_opt(&mut reader)
            .expect("legacy 90-byte COI1 must decode")
            .expect("present COI1");
        reader.ensure_eof().expect("eof");
        assert_eq!(decoded[0].play_concept, crate::PlayConcept::HighPnrSpread);
        assert_eq!(decoded[1].play_concept, crate::PlayConcept::HighPnrSpread);
        assert!((decoded[0].spacing_bias - 0.72).abs() < 1e-6);
        assert!((decoded[1].rim_protect_priority - 0.81).abs() < 1e-6);
    }

    #[test]
    fn coi1_tlv_roundtrips_all_six_play_concepts_and_slot_roles_and_rejects_invalid_tag() {
        let all = crate::PlayConcept::ALL;
        for (i, &c0) in all.iter().enumerate() {
            let c1 = all[(i + 1) % all.len()];
            let intents = [
                crate::CoachIntent {
                    play_concept: c0,
                    slot_roles: [
                        crate::OffensiveRole::PrimaryInitiator,
                        crate::OffensiveRole::MovementShooter,
                        crate::OffensiveRole::CornerSpacer,
                        crate::OffensiveRole::HighPostHub,
                        crate::OffensiveRole::RollBig,
                    ],
                    def_roles: [
                        crate::DefensiveRole::PoaStopper,
                        crate::DefensiveRole::OffBallChaser,
                        crate::DefensiveRole::SwitchWing,
                        crate::DefensiveRole::Roamer,
                        crate::DefensiveRole::RimAnchor,
                    ],
                    ..crate::CoachIntent::default()
                },
                crate::CoachIntent {
                    play_concept: c1,
                    slot_roles: [
                        crate::OffensiveRole::PrimaryInitiator,
                        crate::OffensiveRole::SecondaryCreator,
                        crate::OffensiveRole::MovementShooter,
                        crate::OffensiveRole::CornerSpacer,
                        crate::OffensiveRole::PopStretchBig,
                    ],
                    ..crate::CoachIntent::default()
                },
            ];
            let mut buf = Vec::new();
            write_coi1_tlv(&intents, &mut buf);
            assert_eq!(buf.len(), 8 + 152);
            let mut reader = CanonicalReader::new(&buf);
            let decoded = read_coi1_tlv_opt(&mut reader)
                .expect("152-byte COI1 must decode")
                .expect("present COI1");
            reader.ensure_eof().expect("eof");
            assert_eq!(decoded, intents);
        }

        // Verify 102-byte legacy COI1 (M8 checkpoint with play_concept + slot_roles, no def_roles) decodes cleanly
        {
            let mut full = Vec::new();
            let sample = [
                crate::CoachIntent {
                    play_concept: crate::PlayConcept::HornsAction,
                    slot_roles: [
                        crate::OffensiveRole::PrimaryInitiator,
                        crate::OffensiveRole::MovementShooter,
                        crate::OffensiveRole::CornerSpacer,
                        crate::OffensiveRole::HighPostHub,
                        crate::OffensiveRole::RollBig,
                    ],
                    ..crate::CoachIntent::default()
                },
                crate::CoachIntent::default(),
            ];
            write_coi1_tlv(&sample, &mut full);
            let mut legacy102 = Vec::with_capacity(8 + 102);
            legacy102.extend_from_slice(COACH_INTENT_TAG);
            102u32.write_canonical_le(&mut legacy102);
            legacy102.extend_from_slice(&full[8..8 + 102]);
            let mut reader = CanonicalReader::new(&legacy102);
            let decoded = read_coi1_tlv_opt(&mut reader)
                .expect("legacy 102-byte COI1 must decode")
                .expect("present COI1");
            reader.ensure_eof().expect("eof");
            assert_eq!(decoded[0].play_concept, crate::PlayConcept::HornsAction);
            assert_eq!(decoded[0].slot_roles, sample[0].slot_roles);
            assert_eq!(
                decoded[0].def_roles,
                crate::CoachIntent::default().def_roles
            );
        }

        // Corrupt def_roles byte to invalid tags (5 and 255) -> Err(DecodeError::InvalidEnumValue)
        for bad_def in [5u8, 255u8] {
            let mut buf = Vec::new();
            write_coi1_tlv(&[crate::CoachIntent::default(); 2], &mut buf);
            buf[8 + 102] = bad_def;
            let mut reader = CanonicalReader::new(&buf);
            let err =
                read_coi1_tlv_opt(&mut reader).expect_err("invalid DefensiveRole tag must fail");
            assert!(matches!(
                err,
                DecodeError::InvalidEnumValue {
                    field: "DefensiveRole",
                    value,
                } if value == u32::from(bad_def)
            ));
        }

        // Corrupt play_concept byte to invalid tags (6 and 255) -> Err(DecodeError::InvalidEnumValue)
        for bad_tag in [6u8, 255u8] {
            let mut buf = Vec::new();
            write_coi1_tlv(&[crate::CoachIntent::default(); 2], &mut buf);
            // play_concept bytes are at offset 8 + 90 and 8 + 91
            buf[8 + 91] = bad_tag;
            let mut reader = CanonicalReader::new(&buf);
            let err =
                read_coi1_tlv_opt(&mut reader).expect_err("invalid PlayConcept tag must fail");
            assert!(matches!(
                err,
                DecodeError::InvalidEnumValue {
                    field: "PlayConcept",
                    value
                } if value == u32::from(bad_tag)
            ));
        }
    }

    #[test]
    fn pel1_tlv_roundtrips_play_efficiency_ledgers() {
        let ledgers = [
            crate::PlayEfficiencyLedger {
                attempts: [2, 3, 1, 0, 4, 1],
                points: [3, 5, 2, 0, 6, 2],
                last_concept: crate::PlayConcept::SplitAction,
                consecutive_same: 2,
                last_possession_id: 17,
                last_possession_score: 42,
                ato_pending: true,
                last_adaptation_possession_id: 19,
                press_override: crate::engine::l4_coach::coach_intent::PressOverride::ForceOff,
            },
            crate::PlayEfficiencyLedger {
                attempts: [4, 2, 2, 1, 1, 0],
                points: [6, 2, 3, 0, 2, 0],
                last_concept: crate::PlayConcept::FiveOutMotion,
                consecutive_same: 1,
                last_possession_id: 18,
                last_possession_score: 39,
                ato_pending: false,
                last_adaptation_possession_id: u32::MAX,
                press_override: crate::engine::l4_coach::coach_intent::PressOverride::Auto,
            },
        ];
        let mut buf = Vec::new();
        write_pel1_tlv(&ledgers, &mut buf);
        assert_eq!(&buf[..4], PLAY_LEDGER_TAG);
        let mut reader = CanonicalReader::new(&buf);
        let decoded = read_pel1_tlv_opt(&mut reader)
            .expect("PEL1 must decode")
            .expect("present PEL1");
        reader.ensure_eof().expect("eof");
        assert_eq!(decoded, ledgers);
    }

    #[test]
    fn estimate_pass_receiver_meet_point_handles_long_pass_and_bounded_lead() {
        let mut actors = [BeliefSlot::default(); 10];
        // Passer at (-10, 0), Receiver at (5, 0) running away along +x at 4.0 m/s
        actors[0] = BeliefSlot {
            pos_xy: [-10.0, 0.0],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        actors[1] = BeliefSlot {
            pos_xy: [5.0, 0.0],
            vel_xy: [4.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        // Case A: 15m long pass at 12 m/s aimed directly along receiver line (stat_miss == 0)
        // Must NOT return None (old 1.15s cutoff failed here) AND must NOT overshoot far past receiver.
        let ball = BallBelief {
            pos_xy: [-10.0, 0.0],
            vel_xy: [12.0, 0.0],
            in_flight: true,
            visible: true,
            ..BallBelief::default()
        };
        let (slot, meet_xy) = ball
            .estimate_pass_receiver_meet_point(&actors, 0)
            .expect("15m long pass must resolve a valid receiver meet point");
        assert_eq!(slot, 1);
        assert!(
            (meet_xy[0] - 5.0).abs() < 0.5 && meet_xy[1].abs() < 0.5,
            "direct ray pass must prioritize stat_meet without runaway overshoot: got {:?}",
            meet_xy
        );

        // Case B: Diagonal lead pass ahead of cutter moving in +y (stat_miss > 1.2m)
        actors[2] = BeliefSlot {
            pos_xy: [2.0, 1.0],
            vel_xy: [0.0, 5.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        let diag_ball = BallBelief {
            pos_xy: [-4.0, 0.0],
            vel_xy: [10.0, 6.0],
            in_flight: true,
            visible: true,
            ..BallBelief::default()
        };
        let (d_slot, d_meet) = diag_ball
            .estimate_pass_receiver_meet_point(&actors, 0)
            .expect("diagonal lead pass must resolve cutter meet point");
        assert_eq!(d_slot, 2);
        assert!(
            d_meet[1] > 2.0,
            "diagonal lead pass must meet cutter ahead along +y: got {:?}",
            d_meet
        );

        // Case C: Slow lob/bounce pass 1.4m past passer (cur_along = -1.4, cur_dist = 1.4 >= 1.35)
        // must NOT match the passer behind the ball, and must match the receiver ahead.
        let mut lob_actors = [BeliefSlot::default(); 10];
        lob_actors[0] = BeliefSlot {
            pos_xy: [0.0, 0.0],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        lob_actors[1] = BeliefSlot {
            pos_xy: [10.0, 1.5],
            vel_xy: [0.0, 2.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        let lob_ball = BallBelief {
            pos_xy: [1.4, 0.0],
            vel_xy: [6.0, 1.2],
            in_flight: true,
            visible: true,
            ..BallBelief::default()
        };
        let (l_slot, l_meet) = lob_ball
            .estimate_pass_receiver_meet_point(&lob_actors, 0)
            .expect("receiver ahead of lob must match");
        assert_eq!(
            l_slot, 1,
            "passer behind ball at cur_dist=1.4m must be excluded"
        );

        // Case D: Exact 180-degree Home/Away symmetry
        let mut mir_actors = [BeliefSlot::default(); 10];
        mir_actors[5] = BeliefSlot {
            pos_xy: [0.0, 0.0],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        mir_actors[6] = BeliefSlot {
            pos_xy: [-10.0, -1.5],
            vel_xy: [0.0, -2.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            active: true,
            ..BeliefSlot::default()
        };
        let mir_ball = BallBelief {
            pos_xy: [-1.4, 0.0],
            vel_xy: [-6.0, -1.2],
            in_flight: true,
            visible: true,
            ..BallBelief::default()
        };
        let (m_slot, m_meet) = mir_ball
            .estimate_pass_receiver_meet_point(&mir_actors, 1)
            .expect("mirrored away receiver must match");
        assert_eq!(m_slot, 6);
        assert!(
            (m_meet[0] + l_meet[0]).abs() < 1.0e-9 && (m_meet[1] + l_meet[1]).abs() < 1.0e-9,
            "180-deg symmetry broken: home={:?} vs away={:?}",
            l_meet,
            m_meet
        );
    }

    #[test]
    fn plh1_tlv_roundtrip_preserves_m23_harness_fields() {
        let mut arr = [PlayerHarness::default(); 10];
        arr[2].prev_shell_role = 3;
        arr[2].drive_stall_ticks = 4;
        arr[2].last_screen_end_tick = 12345;
        let mut buf = Vec::new();
        write_plh1_tlv(&arr, &mut buf);
        let mut reader = CanonicalReader::new(&buf);
        let decoded = read_plh1_tlv_opt(&mut reader)
            .expect("decode PLH1")
            .expect("present PLH1");
        reader.ensure_eof().expect("eof");
        assert_eq!(decoded[2].prev_shell_role, 3);
        assert_eq!(decoded[2].drive_stall_ticks, 4);
        assert_eq!(decoded[2].last_screen_end_tick, 12345);
    }
}
