use hoops_core::{GameRecordEventPayload, GameRecordEventV1, PassKind, RuleCode};

use crate::header::Hps1Header;

pub fn format_clock_zh(quarter: u8, ds: u16) -> String {
    let q_str = if quarter <= 4 {
        format!("Q{quarter}")
    } else {
        format!("OT{}", quarter - 4)
    };
    let mins = ds / 600;
    let secs = (ds % 600) / 10;
    let tenths = ds % 10;
    format!("{q_str} {mins:02}:{secs:02}.{tenths}")
}

/// Demark the built-in archetypes only; other players may actually be named Arch.
fn display_player_name<'a>(player_id: &str, display_name: &'a str) -> &'a str {
    let built_in = ["bay_p", "bos_p", "den_p", "min_p"].iter().any(|prefix| {
        matches!(
            player_id.strip_prefix(*prefix).map(str::as_bytes),
            Some([b'0', b'1'..=b'9'] | [b'1', b'0'..=b'2'])
        )
    });
    let name = display_name.trim();
    if built_in {
        if let Some(prefix) = name.strip_suffix("Arch") {
            let plain = prefix.trim_end();
            if !plain.is_empty() && plain.len() < prefix.len() {
                return plain;
            }
        }
    }
    name
}

fn player_label(header: &Hps1Header, roster_idx: u8) -> String {
    if roster_idx as usize >= 30 {
        return format!("#{roster_idx}");
    }
    if let Some(r) = header.lookup_player(roster_idx) {
        let name = display_player_name(&r.player_id, &r.display_name);
        if r.jersey_number_code == 100 {
            format!("{name}#00")
        } else {
            format!("{name}#{}", r.jersey_number_code)
        }
    } else {
        format!("#{roster_idx}")
    }
}

fn side_label(side: u8) -> &'static str {
    match side {
        0 => "主队",
        1 => "客队",
        _ => "系统",
    }
}

fn rule_name_zh(code: u16) -> &'static str {
    match RuleCode::from_u16(code) {
        Some(RuleCode::NONE) => "无犯规/违例",
        Some(RuleCode::VIO_OOB) => "出界违例",
        Some(RuleCode::VIO_SHOT_CLOCK) => "进攻计时器24秒违例",
        Some(RuleCode::VIO_8S) => "8秒不过半场违例",
        Some(RuleCode::VIO_BACKCOURT) => "回场违例",
        Some(RuleCode::VIO_OFF_3S) => "进攻3秒违例",
        Some(RuleCode::VIO_DEF_3S) => "防守3秒违例",
        Some(RuleCode::VIO_5S_INBOUND) => "发球5秒违例",
        Some(RuleCode::VIO_5S_POST) => "背打5秒违例",
        Some(RuleCode::VIO_5S_CLOSELY_GUARDED) => "贴防5秒违例",
        Some(RuleCode::VIO_03S_EXPIRED) => "0.3秒超时出手无效",
        Some(RuleCode::VIO_TRAVEL) => "走步违例",
        Some(RuleCode::VIO_DOUBLE_DRIBBLE) => "两次运球违例",
        Some(RuleCode::VIO_KICKED_BALL) => "脚踢球违例",
        Some(RuleCode::VIO_JUMP_BALL) => "跳球违例",
        Some(RuleCode::VIO_FT_VIOLATION) => "罚球违例",
        Some(RuleCode::VIO_GOALTEND) => "干扰球(Goaltending)",
        Some(RuleCode::VIO_BASKET_INTERFERENCE) => "干扰篮筐",
        Some(RuleCode::HELD_BALL) => "争球",
        Some(RuleCode::WHISTLE_INADVERTENT) => "误哨",
        Some(RuleCode::FOUL_SHOOTING) => "投篮犯规",
        Some(RuleCode::FOUL_REACH_COMMON) => "普通打手/拉人犯规",
        Some(RuleCode::FOUL_AWAY_FROM_PLAY) => "无球犯规",
        Some(RuleCode::FOUL_INBOUND_BEFORE_RELEASE) => "发球前犯规",
        Some(RuleCode::FOUL_BLOCKING) => "阻挡犯规",
        Some(RuleCode::FOUL_CHARGE) => "进攻撞人犯规",
        Some(RuleCode::FOUL_ILLEGAL_SCREEN) => "非法掩护",
        Some(RuleCode::FOUL_LOOSE_BALL) => "抢篮板/自由球犯规",
        Some(RuleCode::FOUL_DOUBLE) => "双方犯规",
        Some(RuleCode::FOUL_TRANSITION_TAKE) => "转换阻断犯规",
        Some(RuleCode::FOUL_CLEAR_PATH) => "路径犯规",
        Some(RuleCode::FOUL_TECH_CONDUCT) => "技术犯规",
        Some(RuleCode::FOUL_TECH_EXCESSIVE_TIMEOUT) => "超额暂停技术犯规",
        Some(RuleCode::FOUL_FLAGRANT_1) => "一级恶意犯规",
        Some(RuleCode::FOUL_FLAGRANT_2) => "二级恶意犯规(驱逐)",
        Some(RuleCode::FOUL_UNSPORTSMANLIKE) => "违体犯规",
        Some(RuleCode::FOUL_DISQUALIFYING) => "取消比赛资格犯规",
        Some(RuleCode::FOUL_TECH_FLOPPING) => "假摔技术犯规",
        None => "未知规则裁决",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OobText {
    Miss,
    Initial(u8),
    Final(u8),
    Revised(u8),
}

impl OobText {
    fn text(self) -> String {
        match self {
            Self::Miss => "投篮不中，球出界".to_owned(),
            Self::Initial(side) => {
                format!("投篮不中，球出界；初判{}获团队篮板并发球", side_label(side))
            }
            Self::Final(side) => format!("投篮不中，球出界；{}获团队篮板并发球", side_label(side)),
            Self::Revised(side) => format!("出界裁决改判：由{}发球", side_label(side)),
        }
    }
}

/// Presentation state for ordered event streams. It never changes event or box score data.
#[derive(Debug, Default)]
pub struct PbpZhContext {
    rebound: Option<(u32, u8)>,
    miss_out: Option<(u32, u8, u8)>,
    ruling: Option<(u64, u8)>,
}

impl PbpZhContext {
    fn observe(&mut self, ev: &GameRecordEventV1) -> Option<OobText> {
        let is_oob = |code| code == RuleCode::VIO_OOB as u16;
        // The V1 engine emits this specific dead-ball defensive team rebound,
        // then the opposing out-of-bounds violation, then its initial ruling.
        let rebound = self.rebound.take();
        let miss_out = self.miss_out.take();
        match ev.payload {
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx: 0xFF,
                rebound_team,
                is_offensive: 0,
                is_deadball_team_reb: 1,
                scramble_origin: 3,
                ..
            } if rebound_team < 2 => self.rebound = Some((ev.tick, rebound_team)),
            GameRecordEventPayload::ViolationTriggered {
                offender_roster_idx,
                team_side,
                rule_code,
                ..
            } if is_oob(rule_code) => {
                if let Some((tick, side)) =
                    rebound.filter(|&(tick, side)| tick == ev.tick && team_side == 1 - side)
                {
                    self.miss_out = Some((tick, side, offender_roster_idx));
                    return Some(OobText::Miss);
                }
            }
            GameRecordEventPayload::RefereeInitialCall {
                ruling_id,
                offending_side,
                offender_roster_idx,
                initial_rule_code,
            } => {
                self.ruling = None;
                if is_oob(initial_rule_code) {
                    if let Some((_, side, _)) = miss_out.filter(|&(tick, side, roster)| {
                        tick == ev.tick
                            && offending_side == 1 - side
                            && offender_roster_idx == roster
                    }) {
                        self.ruling = Some((ruling_id, side));
                        return Some(OobText::Initial(side));
                    }
                }
            }
            GameRecordEventPayload::RulingFinalized {
                ruling_id,
                final_rule_code,
                resulting_possession_side,
                ..
            } => {
                if let Some((_, initial_side)) = self.ruling.filter(|&(id, _)| id == ruling_id) {
                    self.ruling = None;
                    if is_oob(final_rule_code) && resulting_possession_side < 2 {
                        return Some(if resulting_possession_side == initial_side {
                            OobText::Final(initial_side)
                        } else {
                            OobText::Revised(resulting_possession_side)
                        });
                    }
                }
            }
            _ => {}
        }
        None
    }

    pub fn render(&mut self, header: &Hps1Header, ev: &GameRecordEventV1) -> String {
        self.observe(ev).map_or_else(
            || render_event_zh(header, ev),
            |out| {
                format!(
                    "[{}] {}",
                    format_clock_zh(ev.quarter, ev.game_clock_ds),
                    out.text()
                )
            },
        )
    }
}

/// Render a single event without inferring touching, control or a team rebound.
pub fn render_event_zh(header: &Hps1Header, ev: &GameRecordEventV1) -> String {
    let clk = format_clock_zh(ev.quarter, ev.game_clock_ds);
    let body = match &ev.payload {
        GameRecordEventPayload::PeriodStarted {
            quarter,
            start_mode,
            inbounding_side,
            ..
        } => {
            let mode = if *start_mode == 0 {
                "中圈跳球开局"
            } else {
                "球权箭头发球"
            };
            format!("第{quarter}节开始（{mode}，发球方：{}）", side_label(*inbounding_side))
        }
        GameRecordEventPayload::JumpBallTapped {
            tip_winner_side,
            tapper_roster_idx,
            ..
        } => format!(
            "{} {} 率先拨到球",
            side_label(*tip_winner_side),
            player_label(header, *tapper_roster_idx)
        ),
        GameRecordEventPayload::PossessionEstablished {
            side,
            handler_roster_idx,
            new_shot_clock_ds,
            ..
        } => format!(
            "{} {} 掌控球权（进攻计时器 {}s）",
            side_label(*side),
            player_label(header, *handler_roster_idx),
            if *new_shot_clock_ds >= 0xFFFE {
                "--".to_owned()
            } else {
                format!("{:.1}", *new_shot_clock_ds as f64 / 10.0)
            }
        ),
        GameRecordEventPayload::PassReleased {
            passer_roster_idx,
            target_roster_idx,
            pass_kind,
            is_extra_pass,
            ..
        } => {
            let kind_str = match PassKind::from_u8(*pass_kind) {
                Some(PassKind::Chest) => "胸前直传",
                Some(PassKind::Bounce) => "击地传球",
                Some(PassKind::Lob) => "高吊传球",
                Some(PassKind::Outlet) => "长传快下",
                Some(PassKind::Handoff) => "手递手传球",
                Some(PassKind::Reserved) | None => "传球",
            };
            format!(
                "{} {}{}给 {}",
                player_label(header, *passer_roster_idx),
                if *is_extra_pass != 0 { "额外传导" } else { "" },
                kind_str,
                player_label(header, *target_roster_idx)
            )
        }
        GameRecordEventPayload::PassCompleted {
            catcher_roster_idx,
            bobbled_recovered,
            ..
        } => format!(
            "{} 接球成功{}",
            player_label(header, *catcher_roster_idx),
            if *bobbled_recovered != 0 { "（险些失手后救回）" } else { "" }
        ),
        GameRecordEventPayload::PassIntercepted {
            stealer_roster_idx,
            is_deflection_loose,
            ..
        } => format!(
            "{} {}{}",
            player_label(header, *stealer_roster_idx),
            if *is_deflection_loose != 0 { "点拨破坏传球" } else { "抢断完成" },
            ""
        ),
        GameRecordEventPayload::ShotReleased {
            shooter_roster_idx,
            shot_value,
            release_zone,
            c_geom_centi,
            ..
        } => {
            let zone_str = match *release_zone {
                0 => "篮下",
                1 => "近中距离",
                2 => "远中距离",
                3 => "底角",
                4 => "弧顶/翼侧",
                _ => "半场",
            };
            let contest_str = if *c_geom_centi < 15 {
                "空位"
            } else if *c_geom_centi < 45 {
                "轻度干扰"
            } else if *c_geom_centi < 80 {
                "严密干扰"
            } else {
                "强力封堵"
            };
            format!(
                "{} {zone_str}{shot_value}分出手（{contest_str}，压迫度 {c_geom_centi}%）",
                player_label(header, *shooter_roster_idx)
            )
        }
        GameRecordEventPayload::ShotResolved {
            shooter_roster_idx,
            points_awarded,
            is_blocked,
            blocker_roster_idx,
            is_goaltend,
            assist_roster_idx,
            ..
        } => {
            if *is_goaltend != 0 {
                format!(
                    "{} 干扰球算中 {} 分",
                    player_label(header, *shooter_roster_idx),
                    points_awarded
                )
            } else if *is_blocked != 0 {
                format!(
                    "{} 封盖了 {} 的投篮",
                    player_label(header, *blocker_roster_idx),
                    player_label(header, *shooter_roster_idx)
                )
            } else if *points_awarded > 0 {
                let ast = if (*assist_roster_idx as usize) < 30 {
                    format!("（{} 助攻）", player_label(header, *assist_roster_idx))
                } else {
                    String::new()
                };
                format!(
                    "{} 命中 {} 分球！{}",
                    player_label(header, *shooter_roster_idx),
                    points_awarded,
                    ast
                )
            } else {
                format!("{} 投篮不中", player_label(header, *shooter_roster_idx))
            }
        }
        GameRecordEventPayload::FreeThrowResolved {
            shooter_roster_idx,
            made,
            shot_number,
            total_shots,
            ..
        } => format!(
            "{} 罚球（第{}/{}罚）{}",
            player_label(header, *shooter_roster_idx),
            shot_number,
            total_shots,
            if *made != 0 { "命中" } else { "不中" }
        ),
        GameRecordEventPayload::ReboundSecured {
            rebounder_roster_idx,
            rebound_team,
            is_offensive,
            is_deadball_team_reb,
            ..
        } => {
            if *is_deadball_team_reb != 0 {
                format!("{} 获得死球团队篮板", side_label(*rebound_team))
            } else {
                format!(
                    "{} 摘下{}篮板",
                    player_label(header, *rebounder_roster_idx),
                    if *is_offensive != 0 { "前场进攻" } else { "后场防守" }
                )
            }
        }
        GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx,
            turnover_rule_code,
            stealer_roster_idx,
            is_live_steal,
            ..
        } => {
            if *is_live_steal != 0 {
                format!(
                    "{} 失误，被 {} 抢断",
                    player_label(header, *offender_roster_idx),
                    player_label(header, *stealer_roster_idx)
                )
            } else if *turnover_rule_code == RuleCode::NONE as u16 {
                format!("{} 传球/丢球失误", player_label(header, *offender_roster_idx))
            } else {
                format!(
                    "{} 失误（{}）",
                    player_label(header, *offender_roster_idx),
                    rule_name_zh(*turnover_rule_code)
                )
            }
        }
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if *rule_code == RuleCode::VIO_OOB as u16 => "球出界".to_owned(),
        GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx,
            rule_code,
            ..
        } => format!(
            "{} 吹罚{}",
            player_label(header, *offender_roster_idx),
            rule_name_zh(*rule_code)
        ),
        GameRecordEventPayload::RefereeInitialCall { initial_rule_code, .. }
            if *initial_rule_code == RuleCode::VIO_OOB as u16 => "裁判鸣哨：球出界".to_owned(),
        GameRecordEventPayload::RefereeInitialCall {
            offending_side,
            offender_roster_idx,
            initial_rule_code,
            ..
        } => format!(
            "裁判鸣哨：{} {} {}",
            side_label(*offending_side),
            player_label(header, *offender_roster_idx),
            rule_name_zh(*initial_rule_code)
        ),
        GameRecordEventPayload::ChallengeWindowOpenedRecord {
            ruling_id,
            initial_rule_code,
            eligible_sides_mask,
            ..
        } => format!(
            "{}（裁决#{ruling_id}：{}）",
            if *eligible_sides_mask == 0 { "无可挑战方" } else { "可申请挑战，尚未发起" },
            rule_name_zh(*initial_rule_code)
        ),
        GameRecordEventPayload::CoachChallengeRequested { requester, ruling_id, .. } => format!(
            "{} 教练发起录像挑战（裁决#{ruling_id}）",
            side_label(*requester)
        ),
        GameRecordEventPayload::CoachChallengePendingGrant { requester, .. } => {
            format!("{} 挑战等待裁判批准（FIBA HCC）", side_label(*requester))
        }
        GameRecordEventPayload::CoachChallengeWithdrawn { requester, .. } => {
            format!("{} 撤回本次挑战申请", side_label(*requester))
        }
        GameRecordEventPayload::CoachChallengeReviewed {
            requester,
            overturned,
            final_rule_code,
            ..
        } => format!(
            "录像回放结果（{}发起）：{} -> {}",
            side_label(*requester),
            if *overturned != 0 { "挑战成功改判" } else { "维持原判" },
            rule_name_zh(*final_rule_code)
        ),
        GameRecordEventPayload::RulingFinalized {
            final_rule_code,
            ft_shots_enqueued,
            ..
        } => format!(
            "裁决最终确认：{}（执行 {} 次罚球）",
            rule_name_zh(*final_rule_code),
            ft_shots_enqueued
        ),
        GameRecordEventPayload::UnchallengeableChallengeChargedTimeout {
            requester,
            remaining_timeouts,
            ..
        } => format!(
            "{} 申请不可挑战项目，被扣 1 次暂停（剩余 {}）",
            side_label(*requester),
            remaining_timeouts
        ),
        GameRecordEventPayload::TimeoutGranted {
            reason_tag,
            charged_side,
            home_to_rem,
            away_to_rem,
        } => format!(
            "{}暂停（扣{}，剩余 主{home_to_rem}/客{away_to_rem}）",
            if *reason_tag == 1 { "官方强制" } else { "请求" },
            side_label(*charged_side)
        ),
        GameRecordEventPayload::SubstitutionApplied {
            team_side,
            out_roster_idx,
            in_roster_idx,
            ..
        } => format!(
            "{} 换人：{} 下场，{} 上场",
            side_label(*team_side),
            player_label(header, *out_roster_idx),
            player_label(header, *in_roster_idx)
        ),
        GameRecordEventPayload::DeadTime {
            duration_ds,
            reason_tag,
        } => {
            let label = match *reason_tag {
                0 => "主队请求暂停",
                1 => "客队请求暂停",
                2 => "官方强制暂停",
                3 => "节间休息",
                4 => "中场休息",
                _ => "比赛暂停/死球",
            };
            format!("{label}（时长 {:.1} 秒）", *duration_ds as f64 / 10.0)
        }
        GameRecordEventPayload::AnchoredCommandAbortedRecord {
            ingress_seq,
            abort_reason_code,
            ..
        } => format!("指令#{ingress_seq} 在执行点中止（原因码 0x{abort_reason_code:02X}）"),
        GameRecordEventPayload::ScoringEventAmended {
            shooter_roster_idx,
            old_points,
            new_points,
            ..
        } => format!(
            "回放修正得分：{} 由 {} 分改为 {} 分",
            player_label(header, *shooter_roster_idx),
            old_points,
            new_points
        ),
        GameRecordEventPayload::GameEnded {
            score_home_official,
            score_away_official,
            winner_side,
            ..
        } => format!(
            "比赛结束！官方比分 主队 {score_home_official} : {score_away_official} 客队（胜方：{}）",
            side_label(*winner_side)
        ),
        GameRecordEventPayload::FoulAssessedRecord {
            offending_side,
            offender_roster_idx,
            rule_code,
            resulting_personal_fouls,
            ..
        } => format!(
            "记分台登记犯规：{} {} {}（累计 {} 犯）",
            side_label(*offending_side),
            player_label(header, *offender_roster_idx),
            rule_name_zh(*rule_code),
            resulting_personal_fouls
        ),
        GameRecordEventPayload::ClockAdjusted {
            adjust_reason,
            delta_game_clock_ds_signed,
            new_game_clock_ds,
            ..
        } => {
            let reason_str = match *adjust_reason {
                0 => "Comments II-L 最小走表扣减",
                1 => "回放复核回拨时钟",
                2 => "压哨回补 0.1 秒",
                3 => "技术台官方校表",
                _ => "时钟调整",
            };
            format!(
                "比赛时钟修正（{reason_str}：调整 {:+.1} 秒，剩余 {:.1} 秒）",
                *delta_game_clock_ds_signed as f64 / 10.0,
                *new_game_clock_ds as f64 / 10.0
            )
        }
    };
    format!("[{clk}] {body}")
}

/// Context window of one narrative segment (30 ds = 3 s of game clock).
pub const NARRATIVE_WINDOW_TICKS: u32 = 30;

/// Kind of a narrative segment: live play or a dead-ball stoppage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NarrativeKind {
    Live,
    DeadBall,
}

/// One post-game narrative segment (ARCH §10.5): events of a 30 ds window, or a stoppage from
/// the whistle to the restart, summarised in Chinese and traceable through `event_seqs`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NarrativeSegment {
    pub index: u32,
    pub start_tick: u32,
    pub end_tick: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub kind: NarrativeKind,
    pub possession_side: Option<u8>,
    pub summary: String,
    pub event_seqs: Vec<u64>,
}

#[derive(Debug, Default)]
struct SegmentAccum {
    start_tick: u32,
    end_tick: u32,
    quarter: u8,
    game_clock_ds: u16,
    continuation: bool,
    possession_side: Option<u8>,
    whistle: Option<String>,
    restart: Option<String>,
    passes: u16,
    makes: Vec<String>,
    misses: Vec<String>,
    rebounds: Vec<String>,
    steals: Vec<String>,
    dead_turnovers: Vec<String>,
    seqs: Vec<u64>,
}

/// Streaming narrator: feed events in order; `push` returns a segment once its window closes
/// or a stoppage restarts play, `finish` flushes the last one. Deterministic, events only.
#[derive(Debug, Default)]
pub struct TacticalPbpNarrator {
    current: Option<SegmentAccum>,
    next_index: u32,
    /// Last known possession side, used when a live segment holds no possession event of
    /// its own (e.g. the first segment after the opening tip).
    last_possession_side: Option<u8>,
    pbp_context: PbpZhContext,
}

/// How an event affects segmentation: a stoppage event opens (or joins) a dead-ball segment, a
/// restart ends a dead-ball segment (or opens a live one), anything else extends the current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentRole {
    Stoppage,
    Restart,
    Continuation,
}

fn event_role(payload: &GameRecordEventPayload) -> SegmentRole {
    match payload {
        GameRecordEventPayload::PossessionEstablished { .. }
        | GameRecordEventPayload::PeriodStarted { .. }
        | GameRecordEventPayload::GameEnded { .. } => SegmentRole::Restart,
        GameRecordEventPayload::DeadTime { .. }
        | GameRecordEventPayload::TimeoutGranted { .. }
        | GameRecordEventPayload::RefereeInitialCall { .. }
        | GameRecordEventPayload::ViolationTriggered { .. }
        | GameRecordEventPayload::JumpBallTapped { .. } => SegmentRole::Stoppage,
        _ => SegmentRole::Continuation,
    }
}

fn side_of_roster(roster_idx: u8) -> Option<u8> {
    ((roster_idx as usize) < 30).then_some(roster_idx / 15)
}

impl TacticalPbpNarrator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one event; returns the segments that closed with it (0, 1 or 2).
    pub fn push(&mut self, header: &Hps1Header, ev: &GameRecordEventV1) -> Vec<NarrativeSegment> {
        let oob = self.pbp_context.observe(ev);
        let role = event_role(&ev.payload);
        let mut out = Vec::new();

        // A live segment ends once the window has elapsed since its first event; only a
        // plain continuation event then opens a "continued" segment of the same possession.
        let window_closed = match &self.current {
            Some(c) => {
                c.whistle.is_none()
                    && ev.tick.saturating_sub(c.start_tick) >= NARRATIVE_WINDOW_TICKS
            }
            None => false,
        };
        if window_closed {
            let c = self.current.take().unwrap();
            out.push(self.finalize(header, c));
        }
        let continuation_pending = window_closed && role == SegmentRole::Continuation;

        // A restart joins (and closes) a dead-ball segment but closes a live one; stoppage
        // events join a dead-ball segment awaiting its restart and otherwise close the current.
        let current_is_dead_ball = self.current.as_ref().is_some_and(|c| c.whistle.is_some());
        let awaiting_restart = self
            .current
            .as_ref()
            .is_some_and(|c| c.whistle.is_some() && c.restart.is_none());
        let restart_joins_dead_ball = role == SegmentRole::Restart && current_is_dead_ball;
        let closes_current = match role {
            SegmentRole::Restart => self.current.is_some() && !current_is_dead_ball,
            SegmentRole::Stoppage => self.current.is_some() && !awaiting_restart,
            SegmentRole::Continuation => false,
        };
        if closes_current {
            let c = self.current.take().unwrap();
            out.push(self.finalize(header, c));
        }

        let c = self.current.get_or_insert_with(|| SegmentAccum {
            start_tick: ev.tick,
            quarter: ev.quarter,
            game_clock_ds: ev.game_clock_ds,
            continuation: continuation_pending,
            ..SegmentAccum::default()
        });
        c.end_tick = ev.tick;
        c.seqs.push(ev.event_seq);
        if let Some(oob) = oob {
            c.whistle = Some(oob.text());
        } else {
            Self::absorb(header, c, ev);
        }

        // The restart that ends a dead-ball segment belongs to that segment.
        if restart_joins_dead_ball {
            let c = self.current.take().unwrap();
            out.push(self.finalize(header, c));
        }
        out
    }

    pub fn finish(&mut self, header: &Hps1Header) -> Option<NarrativeSegment> {
        let c = self.current.take()?;
        if c.seqs.is_empty() {
            return None;
        }
        Some(self.finalize(header, c))
    }

    /// Batch convenience over [`Self::push`] and [`Self::finish`].
    pub fn narrate(header: &Hps1Header, events: &[GameRecordEventV1]) -> Vec<NarrativeSegment> {
        let mut n = Self::new();
        let mut out = Vec::new();
        for ev in events {
            out.extend(n.push(header, ev));
        }
        out.extend(n.finish(header));
        out
    }

    fn absorb(header: &Hps1Header, c: &mut SegmentAccum, ev: &GameRecordEventV1) {
        match &ev.payload {
            GameRecordEventPayload::PassReleased { .. } => c.passes += 1,
            GameRecordEventPayload::ShotResolved {
                shooter_roster_idx,
                points_awarded,
                is_blocked,
                blocker_roster_idx,
                assist_roster_idx,
                ..
            } => {
                if *points_awarded > 0 {
                    let ast = if (*assist_roster_idx as usize) < 30 {
                        format!("（{} 助攻）", player_label(header, *assist_roster_idx))
                    } else {
                        String::new()
                    };
                    c.makes.push(format!(
                        "{} 命中 {points_awarded} 分{ast}",
                        player_label(header, *shooter_roster_idx)
                    ));
                } else if *is_blocked != 0 {
                    c.misses.push(format!(
                        "{} 出手被封盖（{}）",
                        player_label(header, *shooter_roster_idx),
                        player_label(header, *blocker_roster_idx)
                    ));
                } else {
                    c.misses.push(format!(
                        "{} 出手不中",
                        player_label(header, *shooter_roster_idx)
                    ));
                }
                if c.possession_side.is_none() {
                    c.possession_side = side_of_roster(*shooter_roster_idx);
                }
            }
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx,
                is_offensive,
                is_deadball_team_reb,
                ..
            } => {
                if *is_deadball_team_reb == 0 {
                    c.rebounds.push(format!(
                        "{} 摘下{}篮板",
                        player_label(header, *rebounder_roster_idx),
                        if *is_offensive != 0 {
                            "前场进攻"
                        } else {
                            "后场防守"
                        }
                    ));
                }
            }
            GameRecordEventPayload::TurnoverCommitted {
                offender_roster_idx,
                turnover_rule_code,
                stealer_roster_idx,
                is_live_steal,
                ..
            } => {
                if *is_live_steal != 0 {
                    c.steals.push(format!(
                        "{} 抢断 {}",
                        player_label(header, *stealer_roster_idx),
                        player_label(header, *offender_roster_idx)
                    ));
                } else {
                    c.dead_turnovers.push(format!(
                        "{} 失误（{}）",
                        player_label(header, *offender_roster_idx),
                        rule_name_zh(*turnover_rule_code)
                    ));
                }
            }
            GameRecordEventPayload::PossessionEstablished {
                side,
                handler_roster_idx,
                new_shot_clock_ds,
                ..
            } => {
                c.possession_side = Some(*side);
                let clock = if *new_shot_clock_ds >= 0xFFFE {
                    "--".to_owned()
                } else {
                    format!("{:.1}", f64::from(*new_shot_clock_ds) / 10.0)
                };
                c.restart = Some(format!(
                    "{} {} 掌控球权（进攻计时器 {clock}s）",
                    side_label(*side),
                    player_label(header, *handler_roster_idx)
                ));
            }
            GameRecordEventPayload::RefereeInitialCall {
                initial_rule_code, ..
            } if *initial_rule_code == RuleCode::VIO_OOB as u16 => {
                c.whistle = Some("裁判鸣哨：球出界".to_owned());
            }
            GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                if *rule_code == RuleCode::VIO_OOB as u16 =>
            {
                c.whistle.get_or_insert_with(|| "球出界".to_owned());
            }
            GameRecordEventPayload::RefereeInitialCall {
                offending_side,
                offender_roster_idx,
                initial_rule_code,
                ..
            } => {
                c.whistle = Some(format!(
                    "裁判鸣哨：{} {} {}",
                    side_label(*offending_side),
                    player_label(header, *offender_roster_idx),
                    rule_name_zh(*initial_rule_code)
                ));
            }
            GameRecordEventPayload::ViolationTriggered {
                offender_roster_idx,
                rule_code,
                ..
            } => {
                if c.whistle.is_none() {
                    c.whistle = Some(format!(
                        "{} {}",
                        player_label(header, *offender_roster_idx),
                        rule_name_zh(*rule_code)
                    ));
                }
            }
            GameRecordEventPayload::FoulAssessedRecord {
                offending_side,
                offender_roster_idx,
                rule_code,
                resulting_personal_fouls,
                ..
            } => {
                if c.whistle.is_none() {
                    c.whistle = Some(format!(
                        "{} {} {}（累计 {resulting_personal_fouls} 犯）",
                        side_label(*offending_side),
                        player_label(header, *offender_roster_idx),
                        rule_name_zh(*rule_code)
                    ));
                }
            }
            GameRecordEventPayload::DeadTime {
                duration_ds,
                reason_tag,
            } => {
                if c.whistle.is_some() {
                    return;
                }
                let label = match *reason_tag {
                    0 => "主队请求暂停",
                    1 => "客队请求暂停",
                    2 => "官方强制暂停",
                    3 => "节间休息",
                    4 => "中场休息",
                    _ => "比赛暂停/死球",
                };
                c.whistle = Some(format!(
                    "{label}（时长 {:.1} 秒）",
                    f64::from(*duration_ds) / 10.0
                ));
            }
            GameRecordEventPayload::TimeoutGranted {
                reason_tag,
                charged_side,
                ..
            } => {
                if c.whistle.is_some() {
                    return;
                }
                c.whistle = Some(format!(
                    "{}暂停（{}）",
                    side_label(*charged_side),
                    if *reason_tag == 1 {
                        "官方强制"
                    } else {
                        "请求"
                    }
                ));
            }
            GameRecordEventPayload::PeriodStarted {
                quarter,
                inbounding_side,
                ..
            } => {
                if c.whistle.is_none() {
                    c.whistle = Some(format!("第{quarter}节开始"));
                }
                c.restart = Some(format!("发球方：{}", side_label(*inbounding_side)));
                // The segment belongs to the side that restarts play after the break.
                c.possession_side = Some(*inbounding_side);
            }
            GameRecordEventPayload::JumpBallTapped {
                tip_winner_side,
                tapper_roster_idx,
                ..
            } => {
                if c.whistle.is_some() {
                    return;
                }
                c.whistle = Some(format!(
                    "跳球：{} {} 率先拨到球",
                    side_label(*tip_winner_side),
                    player_label(header, *tapper_roster_idx)
                ));
            }
            GameRecordEventPayload::GameEnded {
                score_home_official,
                score_away_official,
                winner_side,
                ..
            } => {
                c.whistle = Some(format!(
                    "比赛结束：主队 {score_home_official} : {score_away_official} 客队（胜方：{}）",
                    side_label(*winner_side)
                ));
            }
            _ => {}
        }
    }

    fn finalize(&mut self, _header: &Hps1Header, mut c: SegmentAccum) -> NarrativeSegment {
        self.next_index += 1;
        if c.possession_side.is_none() {
            c.possession_side = self.last_possession_side;
        } else {
            self.last_possession_side = c.possession_side;
        }
        let side = c
            .possession_side
            .map(side_label)
            .unwrap_or("双方")
            .to_owned();
        let summary = if let Some(whistle) = &c.whistle {
            match &c.restart {
                Some(r) => format!("死球：{whistle}；{r}"),
                None => format!("死球：{whistle}"),
            }
        } else {
            let mut parts: Vec<String> = Vec::new();
            if c.passes > 0 {
                parts.push(format!("{} 次传导", c.passes));
            }
            parts.extend(c.makes.iter().cloned());
            parts.extend(c.misses.iter().cloned());
            parts.extend(c.rebounds.iter().cloned());
            parts.extend(c.steals.iter().cloned());
            parts.extend(c.dead_turnovers.iter().cloned());
            let cont = if c.continuation { "（续）" } else { "" };
            if parts.is_empty() {
                format!("{side}回合{cont}：持球推进")
            } else {
                format!("{side}回合{cont}：{}", parts.join("，"))
            }
        };
        NarrativeSegment {
            index: self.next_index - 1,
            start_tick: c.start_tick,
            end_tick: c.end_tick,
            quarter: c.quarter,
            game_clock_ds: c.game_clock_ds,
            kind: if c.whistle.is_some() {
                NarrativeKind::DeadBall
            } else {
                NarrativeKind::Live
            },
            possession_side: c.possession_side,
            summary,
            event_seqs: c.seqs,
        }
    }
}
