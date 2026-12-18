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
}

/// L4 教练发给己方的共享进攻概念先验（0-alloc, `Copy`）。
///
/// 用于引导半场结构性落位与弧顶发起触发语法（随后自然流入 Read & React），
/// 绝不作为硬编码逐拍脚本或固定拍数状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayConcept {
    /// 5-Out 动态空间：五人拉开三分线外，重传切、突分与外线牵制
    FiveOutMotion,
    /// 高位挡拆拉开：持球人在弧顶发起高位挡拆，其余三人分占两底角与弱侧翼
    #[default]
    HighPnrSpread,
    /// 双高位牛角（Horns）：两名大个子落位两肘区，两射手占两底角，持球人在弧顶选侧挡拆发起
    HornsAction,
    /// 4-Out 1-In：四外一内（弱侧扣篮位/低位轴心 + 外线四射手）
    FourOutOneIn,
}

impl PlayConcept {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::FiveOutMotion => 0,
            Self::HighPnrSpread => 1,
            Self::HornsAction => 2,
            Self::FourOutOneIn => 3,
        }
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::FiveOutMotion,
            2 => Self::HornsAction,
            3 => Self::FourOutOneIn,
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
            _ => Err(crate::canonical_le_bytes::DecodeError::InvalidEnumValue {
                field: "PlayConcept",
                value: u32::from(v),
            }),
        }
    }
}

/// L4 教练发给**己方球员**的共享战术意图先验（0-alloc, `Copy`）。
///
/// 球员在 `l3_cognition::affordance` 与 `l3_cognition::policy` 中仅将己方 `CoachIntent`
/// 作为效用偏置参考，永不作为硬坐标或硬状态机命令。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoachIntent {
    // --- 进攻共享原则 ---
    /// 共享进攻起手与结构空间概念先验
    pub play_concept: PlayConcept,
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
}

impl Default for CoachIntent {
    fn default() -> Self {
        Self {
            play_concept: PlayConcept::HighPnrSpread,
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
    /// 从己方球队配置、场上阵容与当前防守方案派生**己方** `CoachIntent`（严格只读己方数据）。
    pub(in crate::engine) fn compute_own_coach_intent(&self, team_idx: usize) -> CoachIntent {
        let tactics = &self.teams[team_idx].tactics;
        let lineup = self.state.team_states[team_idx].active_lineup_slots;

        // 统计己方场上外线射手、内线高度与空间能力（严格只读己方数据，0-alloc）
        let mut three_sum = 0.0_f64;
        let mut active_count = 0.0_f64;
        let mut shooters_count = 0u8;
        let mut bigs_count = 0u8;
        let mut min_three = 99u8;
        for &r in &lineup {
            if r != ROSTER_IDX_NONE {
                let snap = &self.teams[team_idx].players[usize::from(r) % 15];
                let tp = snap.attributes[AttrIdx::ThreePoint];
                let st = snap.attributes[AttrIdx::Strength];
                three_sum += f64::from(tp);
                active_count += 1.0;
                if tp >= 72 {
                    shooters_count += 1;
                }
                if snap.physical.height_cm >= 203.0 || st >= 76 {
                    bigs_count += 1;
                }
                if tp < min_three {
                    min_three = tp;
                }
            }
        }
        let avg_three = if active_count > 0.0 {
            three_sum / active_count
        } else {
            75.0
        };
        let spacing_bias = (0.40 + (avg_three - 60.0) / 80.0).clamp(0.30, 0.92) as f32;

        // 从己方阵容属性、tactics.default_spacing 与 play_weights 确定性推导 PlayConcept（0-alloc）
        let mut w_five_out = if min_three >= 68 && shooters_count >= 4 {
            0.45
        } else {
            0.15
        } + if tactics.default_spacing >= 5 {
            0.35
        } else {
            0.0
        };
        let mut w_high_pnr =
            0.40 + if bigs_count >= 1 && shooters_count >= 3 {
                0.25
            } else {
                0.0
            } + if tactics.default_spacing == 4 {
                0.15
            } else {
                0.0
            };
        let mut w_horns = if bigs_count >= 2 { 0.48 } else { 0.12 };
        let mut w_four_out_one_in = if min_three < 65 && bigs_count >= 1 {
            0.50
        } else {
            0.15
        } + if tactics.default_spacing <= 3 {
            0.30
        } else {
            0.0
        };
        for (play_id, weight) in &tactics.play_weights {
            if *weight <= 0.0 {
                continue;
            }
            let w = (*weight).min(1.0);
            let bytes = play_id.as_bytes();
            let contains_ci = |needle: &[u8]| -> bool {
                bytes.windows(needle.len()).any(|win| {
                    win.iter()
                        .zip(needle.iter())
                        .all(|(a, b)| a.to_ascii_lowercase() == *b)
                })
            };
            if contains_ci(b"horns") {
                w_horns += w * 0.65;
            } else if contains_ci(b"five_out") || contains_ci(b"5out") || contains_ci(b"motion") {
                w_five_out += w * 0.65;
            } else if contains_ci(b"post") || contains_ci(b"4out") || contains_ci(b"dunker") {
                w_four_out_one_in += w * 0.65;
            } else if contains_ci(b"pnr") || contains_ci(b"spread") || contains_ci(b"pick") {
                w_high_pnr += w * 0.65;
            }
        }
        let mut play_concept = PlayConcept::HighPnrSpread;
        let mut best_w = w_high_pnr;
        if w_five_out > best_w {
            best_w = w_five_out;
            play_concept = PlayConcept::FiveOutMotion;
        }
        if w_horns > best_w {
            best_w = w_horns;
            play_concept = PlayConcept::HornsAction;
        }
        if w_four_out_one_in > best_w {
            play_concept = PlayConcept::FourOutOneIn;
        }
        let pace_bias = (f64::from(tactics.pace) / 100.0).clamp(0.25, 0.90) as f32;
        let preferred_handler_slot = self.preferred_handler_pos(team_idx, None) as u8;

        // 己方防守原则（仅读己方 defense_plans[team_idx]）
        let plan = &self.state.defense_plans[team_idx];
        let gameplan = self.defenses.get(&plan.gameplan_id());
        let (pnr_drop_bias, pnr_switch_bias, pnr_blitz_bias) =
            match self.audit_defensive_coverage(team_idx) {
                PnrCoverageKind::Switch => (0.15_f32, 0.80_f32, 0.15_f32),
                PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover => {
                    (0.15_f32, 0.20_f32, 0.78_f32)
                }
                PnrCoverageKind::Ice => (0.65_f32, 0.20_f32, 0.25_f32),
                PnrCoverageKind::Drop => (0.75_f32, 0.20_f32, 0.15_f32),
            };
        let (rim_protect_priority, perimeter_pressure, help_aggressiveness) = if let Some(gp) =
            gameplan
        {
            let help = (0.35 + f64::from(gp.help_shrink_level) * 0.22).clamp(0.25, 0.90) as f32;
            let rim = (0.45 + f64::from(gp.help_shrink_level) * 0.18).clamp(0.25, 0.92) as f32;
            let press = (0.72 - f64::from(gp.help_shrink_level) * 0.12).clamp(0.25, 0.92) as f32;
            (rim, press, help)
        } else {
            (0.60, 0.55, 0.55)
        };

        let is_clutch = self.state.quarter >= 4 && self.state.game_clock_ds <= 1800;
        let star_usage_bias = if is_clutch { 0.72 } else { 0.50 };

        CoachIntent {
            play_concept,
            spacing_bias,
            screen_bias: 0.62,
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
            plan.set_gameplan_id(id);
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
        let adaptive = plan.adaptive_coverage();
        if adaptive.escalated {
            return adaptive.active_coverage;
        }
        let gameplan = self.defenses.get(&plan.gameplan_id());
        if let (Some(gameplan), Some(rule_id)) = (gameplan, plan.pnr_rule_override()) {
            if let Some(rule) = gameplan
                .pnr_rules
                .iter()
                .find(|rule| rule.rule_id == rule_id)
            {
                return rule.coverage;
            }
        }
        match gameplan.map(|gameplan| gameplan.base_scheme) {
            Some(1) => PnrCoverageKind::Switch,
            Some(2) => PnrCoverageKind::Blitz,
            _ => PnrCoverageKind::Drop,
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

    /// 防守回合结束钩子（投篮命中与打铁的 `GameMemory` 演化已在 L2 `shot_flight` 统一闭环，绝不执行中央规则覆盖）。
    pub(in crate::engine) fn record_defense_possession_outcome(
        &mut self,
        _def_idx: usize,
        _off_idx: usize,
        _points_allowed: u8,
    ) {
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
        _is_ato_inbound: bool,
        live_transition: bool,
    ) {
        self.state.play_phase_idx[off_idx] = 0;
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.state.transition_lanes = None;
        self.state.transition_window_ds[off_idx] = if live_transition {
            crate::engine::LIVE_TRANSITION_WINDOW_DS
        } else {
            0
        };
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
                let ci = &mut self.coach_intents[off_idx];
                match choice.as_str() {
                    "intent_pnr" => {
                        ci.play_concept = PlayConcept::HighPnrSpread;
                        ci.screen_bias = (ci.screen_bias + 0.18).min(0.95);
                    }
                    "intent_space" => {
                        ci.play_concept = PlayConcept::FiveOutMotion;
                        ci.spacing_bias = (ci.spacing_bias + 0.15).min(0.95);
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
