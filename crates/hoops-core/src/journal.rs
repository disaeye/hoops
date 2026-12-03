//! Append-only possession facts and statistical projections. Never a replay boundary source.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::slice::{committed_slice_side, replay_position, ReplayPosition};
use crate::{
    CommandSide, GamePhase, GameRecordEventPayload as Event, GameRecordEventV1, GameState,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PossessionProjection {
    NbaStatsStyleV1,
    Fiba2024V2,
    PbpStats1311StyleV1,
}

impl PossessionProjection {
    pub const fn version(self) -> &'static str {
        match self {
            Self::NbaStatsStyleV1 => "hoops-nba-stats-style-v1",
            Self::Fiba2024V2 => "hoops-fiba-manual-2024-v2-projection-v1",
            Self::PbpStats1311StyleV1 => "hoops-pbpstats-1.3.11-style-v1",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossessionStats {
    pub points: i32,
    pub fga: i32,
    pub fgm: i32,
    pub tpa: i32,
    pub tpm: i32,
    pub ast: i32,
    pub blk: i32,
    pub fta: i32,
    pub ftm: i32,
    pub orb: i32,
    pub turnovers: i32,
}

impl PossessionStats {
    fn add(&mut self, rhs: Self) {
        macro_rules! add {
            ($($field:ident),+) => { $(self.$field += rhs.$field;)+ };
        }
        add!(points, fga, fgm, tpa, tpm, ast, blk, fta, ftm, orb, turnovers);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PossessionEnd {
    ChangedSide,
    PeriodEnded,
    GameEnded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossessionRecord {
    pub id: u32,
    pub offense: CommandSide,
    pub quarter: u8,
    pub start_tick: u32,
    pub end_tick: u32,
    pub start_clock_ds: u16,
    pub end_clock_ds: u16,
    pub end_reason: PossessionEnd,
    pub stats: [PossessionStats; 2],
    pub saw_free_throw_event: bool,
    pub saw_shot: bool,
    /// False for a restart entitlement that never turned into an actual play.
    pub played: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossessionStatsAmended {
    pub amendment_event_seq: u64,
    pub original_shot_event_seq: u64,
    /// Unknown if the journal did not observe the original shot or no segment was resolved.
    pub target_possession_id: Option<u32>,
    pub amended_at_tick: u32,
    pub team: CommandSide,
    pub blocker_team: Option<CommandSide>,
    pub delta: PossessionStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PossessionJournalEntry {
    Closed(PossessionRecord),
    Amended(PossessionStatsAmended),
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossessionJournal {
    open: Option<PossessionRecord>,
    next_id: u32,
    last_tick: Option<u32>,
    last_event_seq: Option<u64>,
    pending_shots: BTreeMap<u32, u8>,
    shot_attribution: BTreeMap<u64, Option<u32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JournalError {
    #[error("journal requires the state of a completed tick")]
    NotComplete,
    #[error("journal tick or event input is not in order")]
    OutOfOrder,
}

impl PossessionJournal {
    pub fn last_completed_tick(&self) -> Option<u32> {
        self.last_tick
    }

    /// Use the same evolving journal across slices; returned entries may be appended
    /// to an archive. `events` contains all events of this one tick, including any
    /// already emitted during PostWhistle, exactly once and in sequence order.
    pub fn observe_tick(
        &mut self,
        tick: u32,
        state: &GameState,
        events: &[GameRecordEventV1],
    ) -> Result<Vec<PossessionJournalEntry>, JournalError> {
        let complete = match replay_position(state) {
            Ok(ReplayPosition::ReadyForPreTick {
                next_tick_to_execute,
            }) => tick.checked_add(1) == Some(next_tick_to_execute),
            Ok(ReplayPosition::GameFinished { final_tick }) => tick == final_tick,
            Err(_) => false,
        };
        if !complete {
            return Err(JournalError::NotComplete);
        }
        if self
            .last_tick
            .is_some_and(|prev| prev.checked_add(1) != Some(tick))
            || events.iter().any(|e| e.tick != tick)
            || self
                .last_event_seq
                .zip(events.first())
                .is_some_and(|(prev, first)| prev >= first.event_seq)
            || events.windows(2).any(|w| w[0].event_seq >= w[1].event_seq)
        {
            return Err(JournalError::OutOfOrder);
        }
        let mut entries = Vec::new();
        for e in events {
            self.observe_event(e, &mut entries);
        }
        match state.game_phase {
            GamePhase::PeriodBreak => self.close(
                tick,
                state.game_clock_ds,
                PossessionEnd::PeriodEnded,
                &mut entries,
            ),
            GamePhase::GameOver => self.close(
                tick,
                state.game_clock_ds,
                PossessionEnd::GameEnded,
                &mut entries,
            ),
            _ => {
                if let Some(side) = committed_slice_side(state) {
                    self.establish(
                        side,
                        tick,
                        state.quarter,
                        state.game_clock_ds,
                        state.game_phase == GamePhase::LiveBall,
                        &mut entries,
                    );
                }
            }
        }
        self.last_tick = Some(tick);
        if let Some(last) = events.last() {
            self.last_event_seq = Some(last.event_seq);
        }
        Ok(entries)
    }

    fn observe_event(&mut self, event: &GameRecordEventV1, out: &mut Vec<PossessionJournalEntry>) {
        let (tick, q, clock) = (event.tick, event.quarter, event.game_clock_ds);
        match event.payload {
            Event::PossessionEstablished { side, .. } => {
                if let Some(side) = team_from_code(side) {
                    self.establish(side, tick, q, clock, true, out);
                }
            }
            Event::ShotReleased {
                shot_id,
                shot_value,
                shooter_roster_idx,
                ..
            } => {
                self.pending_shots.insert(shot_id, shot_value);
                if self.open.is_none() {
                    if let Some(side) = team_from_roster(shooter_roster_idx) {
                        self.establish(side, tick, q, clock, true, out);
                    }
                }
                if let Some(open) = &mut self.open {
                    open.saw_shot = true;
                    open.played = true;
                }
            }
            Event::ShotResolved {
                shot_id,
                shooter_roster_idx,
                scorer_team,
                points_awarded,
                assist_roster_idx,
                foul_on_shot,
                blocker_roster_idx,
                is_blocked,
                ..
            } => {
                let value = self
                    .pending_shots
                    .remove(&shot_id)
                    .unwrap_or(points_awarded);
                if let Some(team) = team_from_roster(shooter_roster_idx) {
                    if self.open.is_none() {
                        self.establish(team, tick, q, clock, true, out);
                    }
                }
                self.shot_attribution
                    .insert(event.event_seq, self.open.as_ref().map(|p| p.id));
                if let Some(open) = &mut self.open {
                    open.saw_shot = true;
                    open.played = true;
                    let scored = points_awarded > 0;
                    if let Some(team) = team_from_code(scorer_team)
                        .or_else(|| team_from_roster(shooter_roster_idx))
                        .and_then(CommandSide::team_index)
                    {
                        let fga = scored || foul_on_shot == 0;
                        open.stats[team].add(PossessionStats {
                            points: i32::from(points_awarded),
                            fga: i32::from(fga),
                            fgm: i32::from(scored),
                            tpa: i32::from(if scored {
                                points_awarded == 3
                            } else {
                                fga && value == 3
                            }),
                            tpm: i32::from(scored && points_awarded == 3),
                            ast: i32::from(scored && assist_roster_idx < 30),
                            ..Default::default()
                        });
                    }
                    if is_blocked != 0 {
                        if let Some(team) =
                            team_from_roster(blocker_roster_idx).and_then(CommandSide::team_index)
                        {
                            open.stats[team].blk += 1;
                        }
                    }
                }
            }
            Event::FreeThrowResolved {
                team_side,
                made,
                ft_flags,
                is_technical_or_flagrant,
                ..
            } => {
                if self.open.is_none() && is_technical_or_flagrant == 0 {
                    if let Some(team) = team_from_code(team_side) {
                        self.establish(team, tick, q, clock, true, out);
                    }
                }
                if let Some(open) = &mut self.open {
                    open.saw_free_throw_event = true;
                    if ft_flags & 1 != 0 {
                        if let Some(team) =
                            team_from_code(team_side).and_then(CommandSide::team_index)
                        {
                            let made = i32::from(made != 0);
                            open.stats[team].add(PossessionStats {
                                fta: 1,
                                ftm: made,
                                points: made,
                                ..Default::default()
                            });
                            open.played = true;
                        }
                    }
                }
            }
            Event::ReboundSecured {
                rebound_team,
                is_offensive: 1,
                ..
            } => {
                if let Some((open, team)) = self
                    .open
                    .as_mut()
                    .zip(team_from_code(rebound_team).and_then(CommandSide::team_index))
                {
                    open.stats[team].orb += 1;
                }
            }
            Event::TurnoverCommitted { team_side, .. } => {
                if let Some((open, team)) = self.open.as_mut().zip(team_from_code(team_side)) {
                    if open.offense == team {
                        open.stats[team.team_index().unwrap()].turnovers += 1;
                        open.played = true;
                    }
                }
            }
            Event::ScoringEventAmended {
                original_shot_event_seq,
                team_side,
                pts_delta,
                fga_delta,
                fgm_delta,
                tpa_delta,
                tpm_delta,
                ast_delta,
                blocker_roster_idx,
                blk_delta,
                ..
            } => {
                if let Some(team) = team_from_code(team_side) {
                    out.push(PossessionJournalEntry::Amended(PossessionStatsAmended {
                        amendment_event_seq: event.event_seq,
                        original_shot_event_seq,
                        target_possession_id: self
                            .shot_attribution
                            .get(&original_shot_event_seq)
                            .copied()
                            .flatten(),
                        amended_at_tick: tick,
                        team,
                        blocker_team: team_from_roster(blocker_roster_idx),
                        delta: PossessionStats {
                            points: pts_delta.into(),
                            fga: fga_delta.into(),
                            fgm: fgm_delta.into(),
                            tpa: tpa_delta.into(),
                            tpm: tpm_delta.into(),
                            ast: ast_delta.into(),
                            blk: blk_delta.into(),
                            ..Default::default()
                        },
                    }));
                }
            }
            _ => {}
        }
    }

    fn establish(
        &mut self,
        offense: CommandSide,
        tick: u32,
        quarter: u8,
        clock: u16,
        played: bool,
        out: &mut Vec<PossessionJournalEntry>,
    ) {
        if let Some(open) = &mut self.open {
            if open.offense == offense && open.quarter == quarter {
                open.played |= played;
                return;
            }
            let reason = if open.quarter == quarter {
                PossessionEnd::ChangedSide
            } else {
                PossessionEnd::PeriodEnded
            };
            self.close(tick, clock, reason, out);
        }
        self.next_id += 1;
        self.open = Some(PossessionRecord {
            id: self.next_id,
            offense,
            quarter,
            start_tick: tick,
            end_tick: tick,
            start_clock_ds: clock,
            end_clock_ds: clock,
            end_reason: PossessionEnd::ChangedSide,
            stats: [PossessionStats::default(); 2],
            saw_free_throw_event: false,
            saw_shot: false,
            played,
        });
    }

    fn close(
        &mut self,
        tick: u32,
        clock: u16,
        reason: PossessionEnd,
        out: &mut Vec<PossessionJournalEntry>,
    ) {
        if let Some(mut open) = self.open.take() {
            open.end_tick = tick;
            open.end_clock_ds = clock;
            open.end_reason = reason;
            out.push(PossessionJournalEntry::Closed(open));
        }
    }
}

fn team_from_code(code: u8) -> Option<CommandSide> {
    CommandSide::from_u8(code).filter(|s| s.team_index().is_some())
}

fn team_from_roster(roster: u8) -> Option<CommandSide> {
    (roster < 30).then_some(if roster < 15 {
        CommandSide::Home
    } else {
        CommandSide::Away
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedPossession {
    pub source_ids: Vec<u32>,
    pub record: PossessionRecord,
    pub counted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PossessionTotals {
    pub counted: [u32; 2],
    pub stats: [PossessionStats; 2],
    pub rows: Vec<ProjectedPossession>,
    pub unresolved_amendments: Vec<PossessionStatsAmended>,
}

/// The archive entries are never modified. A scoring revision can change a
/// statistical numerator but cannot move a historical physical boundary.
pub fn project_possessions(
    entries: &[PossessionJournalEntry],
    projection: PossessionProjection,
) -> PossessionTotals {
    let mut rows = Vec::new();
    let mut lookup = BTreeMap::new();
    for e in entries {
        if let PossessionJournalEntry::Closed(p) = e {
            lookup.insert(p.id, rows.len());
            rows.push(ProjectedPossession {
                source_ids: vec![p.id],
                record: p.clone(),
                counted: p.played,
            });
        }
    }
    let mut unresolved_amendments = Vec::new();
    for e in entries {
        let PossessionJournalEntry::Amended(a) = e else {
            continue;
        };
        let Some(index) = a.target_possession_id.and_then(|id| lookup.get(&id)) else {
            unresolved_amendments.push(a.clone());
            continue;
        };
        if let Some(team) = a.team.team_index() {
            let mut delta = a.delta;
            delta.blk = 0;
            rows[*index].record.stats[team].add(delta);
        }
        if let Some(blocker) = a.blocker_team.and_then(CommandSide::team_index) {
            rows[*index].record.stats[blocker].blk += a.delta.blk;
        }
    }
    match projection {
        PossessionProjection::NbaStatsStyleV1 => {}
        PossessionProjection::Fiba2024V2 => merge_minis(&mut rows),
        PossessionProjection::PbpStats1311StyleV1 => filter_short_period_rows(&mut rows),
    }
    let mut counted = [0; 2];
    let mut stats = [PossessionStats::default(); 2];
    for row in &rows {
        if row.counted {
            if let Some(team) = row.record.offense.team_index() {
                counted[team] += 1;
            }
        }
        for (total, row_stats) in stats.iter_mut().zip(row.record.stats) {
            total.add(row_stats);
        }
    }
    PossessionTotals {
        counted,
        stats,
        rows,
        unresolved_amendments,
    }
}

/// The FIBA manual does not specify a duration. This project uses an explicit
/// one-second cap and does not merge if the intervening offense took a shot or FT.
fn merge_minis(rows: &mut Vec<ProjectedPossession>) {
    let mut folded: Vec<ProjectedPossession> = Vec::with_capacity(rows.len());
    for row in std::mem::take(rows) {
        let matches = if let [.., a, b] = folded.as_slice() {
            a.record.offense == row.record.offense
                && b.record.offense != row.record.offense
                && a.record.quarter == row.record.quarter
                && b.record.quarter == row.record.quarter
                && a.record.end_reason == PossessionEnd::ChangedSide
                && b.record.end_reason == PossessionEnd::ChangedSide
                && b.record.played
                && !b.record.saw_shot
                && !b.record.saw_free_throw_event
                && b.record.end_tick.saturating_sub(b.record.start_tick) <= 10
        } else {
            false
        };
        if matches {
            let b = folded.pop().unwrap();
            let a = folded.last_mut().unwrap();
            a.source_ids.extend(b.source_ids);
            a.source_ids.extend(row.source_ids);
            a.record.end_tick = row.record.end_tick;
            a.record.end_clock_ds = row.record.end_clock_ds;
            a.record.end_reason = row.record.end_reason;
            a.record.saw_free_throw_event |= row.record.saw_free_throw_event;
            a.record.saw_shot |= row.record.saw_shot;
            a.record.played |= row.record.played;
            a.counted = a.record.played;
            for ((total, middle), last) in a
                .record
                .stats
                .iter_mut()
                .zip(b.record.stats)
                .zip(row.record.stats)
            {
                total.add(middle);
                total.add(last);
            }
        } else {
            folded.push(row);
        }
    }
    *rows = folded;
}

fn filter_short_period_rows(rows: &mut [ProjectedPossession]) {
    let mut later_score_or_ft = false;
    for i in (0..rows.len()).rev() {
        if i + 1 == rows.len() || rows[i + 1].record.quarter != rows[i].record.quarter {
            later_score_or_ft = false;
        }
        let record = &rows[i].record;
        later_score_or_ft |= record.saw_free_throw_event || record.stats.iter().any(|s| s.fgm > 0);
        let early_previous = i == 0
            || rows[i - 1].record.quarter != record.quarter
            || rows[i - 1].record.end_clock_ds > 20;
        if record.end_clock_ds <= 20 && !early_previous && !later_score_or_ft {
            rows[i].counted = false;
        }
    }
}
