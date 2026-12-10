//! Read-only, zero-RNG per-player analytics derived from public frames and game events only.
//!
//! Every card here is available in the live own-side visibility mode as well as post-game,
//! because nothing depends on debug frames or on the opponent's private plan. Operational
//! definitions (screen assists, rim protection) live in this module and reflect public-stream
//! proxies rather than official NBA scoring.
use std::collections::BTreeMap;

use hoops_core::{
    GameRecordEventPayload, GameRecordEventV1, PublicFrameV1, RuleCode, ROSTER_IDX_NONE,
};
use serde::{Deserialize, Serialize};

/// Runtime roster indices are global 15-player blocks: home 0..15, away 15..30.
pub const ROSTER_BLOCK: usize = 15;
/// `PublicFrameV1` flag for a player currently in `SetScreen` state (`frames.rs`).
pub const PUBLIC_FLAG_SET_SCREEN: u8 = 0x02;
/// A screen counts for a make released at most this many ticks after the screen was set.
pub const SCREEN_ASSIST_WINDOW_TICKS: u32 = 35;
/// A screener must be within this distance of the shooter's position at screen time.
pub const SCREEN_ASSIST_MAX_DIST_MM: u32 = 2_500;
/// A rebound by the shooter this close to the release marks a putback (no screen assist).
pub const PUTBACK_WINDOW_TICKS: u32 = 10;
/// Rim shots with the nearest defender this close count as "contested at the rim".
pub const RIM_CONTEST_MAX_DIST_MM: u16 = 1_500;
/// Minimum sample for a (value, zone, contest) qSQ cell before falling back.
pub const QSQ_CELL_MIN_SAMPLE: u32 = 20;
const ZONES: usize = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TurnoverBreakdown {
    pub roster_idx: u8,
    pub steals: u16,
    pub shot_clock: u16,
    pub backcourt_8s: u16,
    pub offensive_foul: u16,
    pub ball_handling: u16,
    pub other: u16,
    pub live_ball: u16,
    pub dead_ball: u16,
    pub total: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlayerShotZoneCard {
    pub roster_idx: u8,
    /// FGA and FGM by `CourtGeometry::shot_zone` (0 Rim, 1 ShortMid, 2 LongMid, 3 Corner3, 4 AboveBreak3).
    pub fga: [u16; ZONES],
    pub fgm: [u16; ZONES],
    pub points: u16,
    pub fga_total: u16,
    pub fgm_total: u16,
    pub fg_pct: f64,
    pub three_fga: u16,
    pub blocked: u16,
    /// Mean empirical FG% of the (value, zone, contest-bucket) cells of this player's shots.
    pub qsq: f64,
    /// `fg_pct - qsq` over the player's own shots.
    pub qsq_diff: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScreenAssistCard {
    pub roster_idx: u8,
    pub screen_assists: u16,
    pub screen_assist_pts: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RimProtectionCard {
    pub roster_idx: u8,
    pub rim_fga_contested: u16,
    pub rim_fgm_allowed: u16,
    pub blocks: u16,
    pub rim_fg_pct_allowed: f64,
    /// Same team's rim FG% allowed when this defender was *not* the nearest defender.
    pub team_rim_fg_pct_other: f64,
    /// `team_rim_fg_pct_other - rim_fg_pct_allowed`; positive means better rim protection.
    pub deterrence: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlayerCards {
    pub turnovers: Vec<TurnoverBreakdown>,
    pub shot_zones: Vec<PlayerShotZoneCard>,
    pub screen_assists: Vec<ScreenAssistCard>,
    pub rim_protection: Vec<RimProtectionCard>,
}

pub fn side_of_roster(roster_idx: u8) -> usize {
    (roster_idx as usize) / ROSTER_BLOCK
}

/// Contest bucket from `c_geom_centi`, matching the linter's B1 [0,25), B2 [25,55), B3 [55,100].
pub fn contest_bucket(c_geom_centi: u16) -> usize {
    match c_geom_centi {
        0..=24 => 0,
        25..=54 => 1,
        _ => 2,
    }
}

#[derive(Clone, Copy)]
struct Shot {
    shooter: u8,
    value: u8,
    zone: usize,
    bucket: usize,
    made: bool,
    blocked: bool,
    defender_slot: u8,
    defender_dist_mm: u16,
    release_tick: u32,
    is_putback: bool,
}

#[derive(Default)]
struct Cell {
    fga: u32,
    fgm: u32,
}

/// Frame index of the last frame with `tick <= target` (frames are sorted by tick).
fn frame_index_at(frames: &[PublicFrameV1], target: u32) -> Option<usize> {
    if frames.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = frames.len();
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if frames[mid].tick <= target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (frames[0].tick <= target).then_some(lo)
}

fn dist_mm(frame: &PublicFrameV1, a: usize, b: usize) -> Option<u32> {
    let pa = &frame.players[a];
    let pb = &frame.players[b];
    if pa.roster_idx == ROSTER_IDX_NONE || pb.roster_idx == ROSTER_IDX_NONE {
        return None;
    }
    let dx = f64::from(pa.x_mm - pb.x_mm);
    let dy = f64::from(pa.y_mm - pb.y_mm);
    Some((dx * dx + dy * dy).sqrt() as u32)
}

/// Project every per-player card from public frames and events.
pub fn project_player_cards(frames: &[PublicFrameV1], events: &[GameRecordEventV1]) -> PlayerCards {
    // ---- shots: join ShotReleased with ShotResolved by shot_id ----
    let mut released: BTreeMap<u32, Shot> = BTreeMap::new();
    let mut resolved: BTreeMap<u32, (bool, bool, u8)> = BTreeMap::new(); // id -> (made, blocked, blocker)
    let mut turnovers: BTreeMap<u8, TurnoverBreakdown> = BTreeMap::new();
    let ordered_events = events.windows(2).all(|w| w[0].tick <= w[1].tick);
    let ordered_frames = frames.windows(2).all(|w| w[0].tick <= w[1].tick);
    let mut last_offensive_rebound = [None; 256];
    let mut first_release_at_tick = [None; 256];

    for ev in events {
        match &ev.payload {
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx,
                is_offensive,
                ..
            } if ordered_events && *is_offensive != 0 => {
                last_offensive_rebound[usize::from(*rebounder_roster_idx)] = Some(ev.tick);
            }
            GameRecordEventPayload::ShotReleased {
                shot_id,
                shooter_roster_idx,
                shot_value,
                release_zone,
                defender_slot,
                nearest_def_dist_mm,
                c_geom_centi,
                ..
            } => {
                let zone = (*release_zone as usize).min(ZONES - 1);
                let shooter = usize::from(*shooter_roster_idx);
                let is_putback = if ordered_events {
                    // The old scan stops at the first release by this shooter on
                    // this tick, even if more releases or rebounds share the tick.
                    match first_release_at_tick[shooter] {
                        Some((tick, putback)) if tick == ev.tick => putback,
                        _ => {
                            let putback = last_offensive_rebound[shooter]
                                .is_some_and(|tick| ev.tick - tick <= PUTBACK_WINDOW_TICKS);
                            first_release_at_tick[shooter] = Some((ev.tick, putback));
                            putback
                        }
                    }
                } else {
                    false
                };
                released.insert(
                    *shot_id,
                    Shot {
                        shooter: *shooter_roster_idx,
                        value: *shot_value,
                        zone,
                        bucket: contest_bucket(*c_geom_centi),
                        made: false,
                        blocked: false,
                        defender_slot: *defender_slot,
                        defender_dist_mm: *nearest_def_dist_mm,
                        release_tick: ev.tick,
                        is_putback,
                    },
                );
            }
            GameRecordEventPayload::ShotResolved {
                shot_id,
                points_awarded,
                is_blocked,
                blocker_roster_idx,
                ..
            } => {
                resolved.insert(
                    *shot_id,
                    (*points_awarded > 0, *is_blocked != 0, *blocker_roster_idx),
                );
            }
            GameRecordEventPayload::TurnoverCommitted {
                offender_roster_idx,
                turnover_rule_code,
                stealer_roster_idx,
                is_live_steal,
                ..
            } => {
                let r = *offender_roster_idx;
                let entry = turnovers.entry(r).or_insert_with(|| TurnoverBreakdown {
                    roster_idx: r,
                    ..TurnoverBreakdown::default()
                });
                let stolen = *stealer_roster_idx != ROSTER_IDX_NONE || *is_live_steal != 0;
                let code = *turnover_rule_code;
                if stolen {
                    entry.steals += 1;
                } else if code == RuleCode::VIO_SHOT_CLOCK as u16 {
                    entry.shot_clock += 1;
                } else if code == RuleCode::VIO_8S as u16 || code == RuleCode::VIO_BACKCOURT as u16
                {
                    entry.backcourt_8s += 1;
                } else if code == RuleCode::FOUL_CHARGE as u16 {
                    entry.offensive_foul += 1;
                } else if code == RuleCode::VIO_TRAVEL as u16
                    || code == RuleCode::VIO_DOUBLE_DRIBBLE as u16
                    || code == RuleCode::VIO_KICKED_BALL as u16
                {
                    entry.ball_handling += 1;
                } else {
                    entry.other += 1;
                }
                if *is_live_steal != 0 {
                    entry.live_ball += 1;
                } else {
                    entry.dead_ball += 1;
                }
                entry.total += 1;
            }
            _ => {}
        }
    }

    let shots: Vec<Shot> = released
        .into_iter()
        .map(|(id, mut shot)| {
            if let Some(&(made, blocked, _)) = resolved.get(&id) {
                shot.made = made;
                shot.blocked = blocked;
            }
            shot
        })
        .collect();

    // ---- qSQ cells over the whole data set (both teams) ----
    let mut cells_vzb: BTreeMap<(u8, usize, usize), Cell> = BTreeMap::new();
    let mut cells_vz: BTreeMap<(u8, usize), Cell> = BTreeMap::new();
    let mut cell_all = Cell::default();
    for s in &shots {
        let e = cells_vzb.entry((s.value, s.zone, s.bucket)).or_default();
        e.fga += 1;
        e.fgm += u32::from(s.made);
        let e = cells_vz.entry((s.value, s.zone)).or_default();
        e.fga += 1;
        e.fgm += u32::from(s.made);
        cell_all.fga += 1;
        cell_all.fgm += u32::from(s.made);
    }
    let pct = |c: &Cell| {
        if c.fga > 0 {
            c.fgm as f64 / c.fga as f64
        } else {
            0.0
        }
    };
    let cell_pct = |s: &Shot| -> f64 {
        if let Some(c) = cells_vzb.get(&(s.value, s.zone, s.bucket)) {
            if c.fga >= QSQ_CELL_MIN_SAMPLE {
                return pct(c);
            }
        }
        if let Some(c) = cells_vz.get(&(s.value, s.zone)) {
            return pct(c);
        }
        pct(&cell_all)
    };

    // ---- shot zones per player ----
    let mut zones: BTreeMap<u8, PlayerShotZoneCard> = BTreeMap::new();
    let mut qsq_sum: BTreeMap<u8, (f64, u32)> = BTreeMap::new();
    for s in &shots {
        let q = cell_pct(s);
        let card = zones
            .entry(s.shooter)
            .or_insert_with(|| PlayerShotZoneCard {
                roster_idx: s.shooter,
                ..PlayerShotZoneCard::default()
            });
        card.fga[s.zone] += 1;
        card.fga_total += 1;
        card.points += if s.made { u16::from(s.value) } else { 0 };
        if s.made {
            card.fgm[s.zone] += 1;
            card.fgm_total += 1;
        }
        if s.value >= 3 {
            card.three_fga += 1;
        }
        if s.blocked {
            card.blocked += 1;
        }
        let acc = qsq_sum.entry(s.shooter).or_insert((0.0, 0));
        acc.0 += q;
        acc.1 += 1;
    }
    for (r, card) in zones.iter_mut() {
        card.fg_pct = if card.fga_total > 0 {
            card.fgm_total as f64 / card.fga_total as f64
        } else {
            0.0
        };
        if let Some(&(sum, n)) = qsq_sum.get(r) {
            if n > 0 {
                card.qsq = sum / n as f64;
                card.qsq_diff = card.fg_pct - card.qsq;
            }
        }
    }

    // ---- rim protection: defender roster at the release frame ----
    let mut rim: BTreeMap<u8, RimProtectionCard> = BTreeMap::new();
    let mut team_rim: BTreeMap<usize, Cell> = BTreeMap::new(); // side -> rim shots with a contested nearest defender
    for s in shots.iter().filter(|s| s.zone == 0) {
        let Some(fi) = frame_index_at(frames, s.release_tick) else {
            continue;
        };
        let slot = s.defender_slot as usize;
        if slot >= frames[fi].players.len() {
            continue;
        }
        let def_roster = frames[fi].players[slot].roster_idx;
        if def_roster == ROSTER_IDX_NONE || s.defender_dist_mm > RIM_CONTEST_MAX_DIST_MM {
            continue;
        }
        let side = side_of_roster(def_roster);
        let card = rim.entry(def_roster).or_insert_with(|| RimProtectionCard {
            roster_idx: def_roster,
            ..RimProtectionCard::default()
        });
        card.rim_fga_contested += 1;
        if s.made {
            card.rim_fgm_allowed += 1;
        }
        let team = team_rim.entry(side).or_default();
        team.fga += 1;
        team.fgm += u32::from(s.made);
    }
    // Blocks belong to the blocker regardless of distance.
    for (_id, (blocked, blocker)) in resolved.iter().map(|(id, &(_, b, bl))| (id, (b, bl))) {
        if blocked && blocker != ROSTER_IDX_NONE {
            if let Some(card) = rim.get_mut(&blocker) {
                card.blocks += 1;
            } else {
                rim.insert(
                    blocker,
                    RimProtectionCard {
                        roster_idx: blocker,
                        blocks: 1,
                        ..RimProtectionCard::default()
                    },
                );
            }
        }
    }
    // team_rim_fg_pct_other: team rate excluding this defender's own contested shots.
    for (r, card) in rim.iter_mut() {
        let side = side_of_roster(*r);
        card.rim_fg_pct_allowed = if card.rim_fga_contested > 0 {
            card.rim_fgm_allowed as f64 / card.rim_fga_contested as f64
        } else {
            0.0
        };
        if let Some(team) = team_rim.get(&side) {
            let other_fga = team.fga.saturating_sub(u32::from(card.rim_fga_contested));
            let other_fgm = team.fgm.saturating_sub(u32::from(card.rim_fgm_allowed));
            card.team_rim_fg_pct_other = if other_fga > 0 {
                other_fgm as f64 / other_fga as f64
            } else {
                0.0
            };
        }
        card.deterrence = card.team_rim_fg_pct_other - card.rim_fg_pct_allowed;
    }

    // ---- screen assists from SetScreen flags in the frames before a make ----
    let mut screens: BTreeMap<u8, ScreenAssistCard> = BTreeMap::new();
    for s in shots.iter().filter(|s| s.made) {
        if s.is_putback || (!ordered_events && released_is_putback(events, s)) {
            continue;
        }
        let Some(fi) = frame_index_at(frames, s.release_tick) else {
            continue;
        };
        let Some(shooter_slot) = frames[fi]
            .players
            .iter()
            .position(|p| p.roster_idx == s.shooter)
        else {
            continue;
        };
        let lo = s.release_tick.saturating_sub(SCREEN_ASSIST_WINDOW_TICKS);
        let window = if ordered_frames {
            let first = frames.partition_point(|f| f.tick < lo);
            // `fi` is the last frame at or before the release, including all
            // equal-tick frames. A gap may leave the entire window empty.
            &frames[first..fi + 1]
        } else {
            frames
        };
        let mut credit: Option<(u32, u8)> = None; // (tick, roster)
        for frame in window
            .iter()
            .filter(|f| f.tick >= lo && f.tick <= s.release_tick)
        {
            let shooter_side = side_of_roster(s.shooter);
            for (i, p) in frame.players.iter().enumerate() {
                if i == shooter_slot
                    || p.roster_idx == ROSTER_IDX_NONE
                    || side_of_roster(p.roster_idx) != shooter_side
                    || p.public_flags & PUBLIC_FLAG_SET_SCREEN == 0
                {
                    continue;
                }
                if dist_mm(frame, i, shooter_slot).is_some_and(|d| d <= SCREEN_ASSIST_MAX_DIST_MM)
                    && credit.is_none_or(|(t, _)| frame.tick >= t)
                {
                    credit = Some((frame.tick, p.roster_idx));
                }
            }
        }
        if let Some((_, roster)) = credit {
            let card = screens.entry(roster).or_insert_with(|| ScreenAssistCard {
                roster_idx: roster,
                ..ScreenAssistCard::default()
            });
            card.screen_assists += 1;
            card.screen_assist_pts += u16::from(s.value);
        }
    }

    let mut turnovers: Vec<TurnoverBreakdown> = turnovers.into_values().collect();
    turnovers.sort_by_key(|t| t.roster_idx);
    let mut shot_zones: Vec<PlayerShotZoneCard> = zones.into_values().collect();
    shot_zones.sort_by_key(|c| c.roster_idx);
    let mut screen_assists: Vec<ScreenAssistCard> = screens.into_values().collect();
    screen_assists.sort_by_key(|c| c.roster_idx);
    let mut rim_protection: Vec<RimProtectionCard> = rim.into_values().collect();
    rim_protection.sort_by_key(|c| c.roster_idx);

    PlayerCards {
        turnovers,
        shot_zones,
        screen_assists,
        rim_protection,
    }
}

/// Whether a made shot was a putback: the shooter grabbed an offensive rebound within
/// `PUTBACK_WINDOW_TICKS` before its release.
fn released_is_putback(events: &[GameRecordEventV1], s: &Shot) -> bool {
    let mut last_rebound: Option<u32> = None;
    for ev in events {
        if ev.tick > s.release_tick {
            break;
        }
        match &ev.payload {
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx,
                is_offensive,
                ..
            } if *is_offensive != 0 && *rebounder_roster_idx == s.shooter => {
                last_rebound = Some(ev.tick);
            }
            GameRecordEventPayload::ShotReleased {
                shooter_roster_idx, ..
            } if *shooter_roster_idx == s.shooter && ev.tick == s.release_tick => {
                return last_rebound
                    .is_some_and(|t| s.release_tick.saturating_sub(t) <= PUTBACK_WINDOW_TICKS);
            }
            _ => {}
        }
    }
    false
}

/// Keep only the cards of one side (`0 = home`, `1 = away`).
impl PlayerCards {
    pub fn retain_side(mut self, side: usize) -> PlayerCards {
        self.turnovers
            .retain(|c| side_of_roster(c.roster_idx) == side);
        self.shot_zones
            .retain(|c| side_of_roster(c.roster_idx) == side);
        self.screen_assists
            .retain(|c| side_of_roster(c.roster_idx) == side);
        self.rim_protection
            .retain(|c| side_of_roster(c.roster_idx) == side);
        self
    }
}
