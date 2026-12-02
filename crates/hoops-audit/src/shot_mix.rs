//! Shot-mix ledger: tags every field-goal attempt with the context the box score
//! cannot see — release zone, nearest defender, pass kind, and how long the shooter
//! held or dribbled the ball before releasing. Built from public frames and events
//! only, so it never changes the engine, the wire format, or the calibration gates.
use std::collections::HashMap;

use hoops_core::{
    GameRecordEventPayload, GameRecordEventV1, PassKind, PublicFrameV1, ROSTER_IDX_NONE,
};
use serde::{Deserialize, Serialize};

/// `CourtGeometry::shot_zone` codes.
pub const ZONE_NAMES: [&str; 5] = ["rim", "short_mid", "long_mid", "corner3", "above_break3"];
/// Wire kind codes; retain the historical metrics key for reserved slot 4.
pub const PASS_KIND_NAMES: [&str; PassKind::Handoff as usize + 1] = [
    PassKind::Chest.audit_name(),
    PassKind::Bounce.audit_name(),
    PassKind::Lob.audit_name(),
    PassKind::Outlet.audit_name(),
    PassKind::Reserved.audit_name(),
    PassKind::Handoff.audit_name(),
];
/// Nearest-defender buckets at release, in metres: < 1.0, 1.0–2.0, 2.0–3.0, ≥ 3.0.
pub const DEF_DIST_EDGES_MM: [u16; 3] = [1000, 2000, 3000];
/// Counterfactual assist windows: `(max dribble ticks, max pass age ticks)`.
pub const WINDOW_VARIANTS: [(u8, u32); 5] = [(3, 15), (0, 25), (8, 10), (3, 10), (1, 8)];

pub const BALL_STATE_DRIBBLE: u8 = 1;
pub const ACTION_DRIVE: u8 = 4;
pub const ACTION_POST_BACKDOWN: u8 = 5;

/// One released field-goal attempt with its release context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttemptRecord {
    pub release_tick: u32,
    pub shooter_roster_idx: u8,
    pub value: u8,
    pub zone: u8,
    pub nearest_def_mm: u16,
    /// Ticks since the last completed pass *to this shooter*, if any.
    pub pass_age_ticks: Option<u32>,
    pub pass_kind: Option<u8>,
    pub extra_pass: bool,
    /// Ticks the shooter spent moving with a live dribble before the release
    /// (same rule the engine uses for `dribbles_since_catch`).
    pub dribble_ticks: u8,
    /// Nearest defender to the shooter at the moment the pass reached them.
    pub catch_dist_mm: Option<u16>,
    /// Action of the nearest defender at release (`PlayerActionState` code).
    pub nearest_def_action: Option<u8>,
    /// Ticks since the shooting team established this possession.
    pub poss_age_ticks: Option<u32>,
    pub made: bool,
    pub count_fga: bool,
    pub assisted: bool,
}

/// Per-game accumulator; feed every frame and event in tick order.
#[derive(Debug, Default)]
pub struct ShotMixLedger {
    pending: HashMap<u32, AttemptRecord>,
    dribbles_since_catch: [u8; 30],
    prev_owner_slot: Option<usize>,
    last_pass: Option<(u32, u8, u8, bool)>,
    last_pass_catch_dist: Option<u16>,
    frame: FrameSnapshot,
    possession: Option<(u32, u8)>,
    attempts: Vec<AttemptRecord>,
}

/// Compact copy of the last public frame, for distances at catch and release.
#[derive(Debug, Clone, Copy, Default)]
struct FrameSnapshot {
    roster: [u8; 10],
    action: [u8; 10],
    x_mm: [i16; 10],
    y_mm: [i16; 10],
}

impl FrameSnapshot {
    fn update(&mut self, f: &PublicFrameV1) {
        for (i, p) in f.players.iter().enumerate() {
            self.roster[i] = p.roster_idx;
            self.action[i] = p.visible_action;
            self.x_mm[i] = p.x_mm;
            self.y_mm[i] = p.y_mm;
        }
    }

    /// `(distance_mm, action)` of the nearest opponent of `roster` within the frame.
    fn nearest_opponent(&self, roster: u8) -> Option<(u16, u8)> {
        if roster >= 30 {
            return None;
        }
        let me = (0..10).find(|&i| self.roster[i] == roster)?;
        let mut best: Option<(u32, u8)> = None;
        for i in 0..10 {
            let other = self.roster[i];
            if other >= 30 || (other / 15) == (roster / 15) {
                continue;
            }
            let d = ((i32::from(self.x_mm[i]) - i32::from(self.x_mm[me])).pow(2)
                + (i32::from(self.y_mm[i]) - i32::from(self.y_mm[me])).pow(2))
                as f64;
            let d = d.sqrt().round() as u32;
            if best.is_none_or(|(b, _)| d < b) {
                best = Some((d, self.action[i]));
            }
        }
        best.map(|(d, a)| (d.min(u16::MAX as u32) as u16, a))
    }
}

impl ShotMixLedger {
    fn slot_roster(f: &PublicFrameV1, slot: usize) -> Option<usize> {
        let r = f.players[slot].roster_idx as usize;
        (r < 30).then_some(r)
    }

    /// Frame hook: counts live-dribble ticks for the ball owner the way the engine
    /// does (`dribble_movement_counts`), resetting on every change of owner.
    pub fn on_frame(&mut self, f: &PublicFrameV1) {
        self.frame.update(f);
        let slot = f.ball_owner_slot;
        if slot < 0 {
            self.prev_owner_slot = None;
            return;
        }
        let slot = slot as usize;
        if self.prev_owner_slot != Some(slot) {
            if let Some(r) = Self::slot_roster(f, slot) {
                self.dribbles_since_catch[r] = 0;
            }
            self.prev_owner_slot = Some(slot);
        }
        let Some(r) = Self::slot_roster(f, slot) else {
            return;
        };
        let p = &f.players[slot];
        let speed_m_s = f64::hypot(f64::from(p.vx_dm_s), f64::from(p.vy_dm_s)) * 0.1;
        if f.ball_state == BALL_STATE_DRIBBLE
            && (speed_m_s > 0.7
                || p.visible_action == ACTION_DRIVE
                || p.visible_action == ACTION_POST_BACKDOWN)
        {
            self.dribbles_since_catch[r] = self.dribbles_since_catch[r].saturating_add(1);
        }
    }

    /// Event hook; must be called after the frame of the same tick.
    pub fn on_event(&mut self, ev: &GameRecordEventV1) {
        match &ev.payload {
            GameRecordEventPayload::PassReleased {
                passer_roster_idx: _,
                target_roster_idx,
                pass_kind,
                is_extra_pass,
                ..
            } => {
                self.last_pass =
                    Some((ev.tick, *target_roster_idx, *pass_kind, *is_extra_pass != 0));
            }
            GameRecordEventPayload::PassCompleted {
                catcher_roster_idx, ..
            } => {
                let c = *catcher_roster_idx as usize;
                if c < 30 {
                    self.dribbles_since_catch[c] = 0;
                }
                if let Some((_, target, kind, extra)) = self.last_pass {
                    if target == *catcher_roster_idx {
                        self.last_pass = Some((ev.tick, *catcher_roster_idx, kind, extra));
                        self.last_pass_catch_dist = self
                            .frame
                            .nearest_opponent(*catcher_roster_idx)
                            .map(|(d, _)| d);
                    }
                }
            }
            GameRecordEventPayload::ShotReleased {
                shot_id,
                shooter_roster_idx,
                shot_value,
                release_zone,
                nearest_def_dist_mm,
                ..
            } => {
                let s = *shooter_roster_idx;
                let (pass_age_ticks, pass_kind, extra_pass) = match self.last_pass {
                    Some((tick, catcher, kind, extra)) if catcher == s => {
                        (Some(ev.tick.saturating_sub(tick)), Some(kind), extra)
                    }
                    _ => (None, None, false),
                };
                let catch_dist_mm = if pass_age_ticks.is_some() {
                    self.last_pass_catch_dist
                } else {
                    None
                };
                self.pending.insert(
                    *shot_id,
                    AttemptRecord {
                        release_tick: ev.tick,
                        shooter_roster_idx: s,
                        value: *shot_value,
                        zone: (*release_zone).min(4),
                        nearest_def_mm: *nearest_def_dist_mm,
                        pass_age_ticks,
                        pass_kind,
                        extra_pass,
                        dribble_ticks: self.dribbles_since_catch[(s as usize).min(29)],
                        catch_dist_mm,
                        nearest_def_action: self.frame.nearest_opponent(s).map(|(_, a)| a),
                        poss_age_ticks: self
                            .possession
                            .filter(|(_, side)| *side == s / 15)
                            .map(|(t, _)| ev.tick.saturating_sub(t)),
                        ..AttemptRecord::default()
                    },
                );
            }
            GameRecordEventPayload::ShotResolved {
                shot_id,
                points_awarded,
                assist_roster_idx,
                foul_on_shot,
                ..
            } => {
                let made = *points_awarded > 0;
                if let Some(a) = self.pending.remove(shot_id) {
                    self.attempts.push(AttemptRecord {
                        made,
                        count_fga: made || *foul_on_shot == 0,
                        assisted: made
                            && *assist_roster_idx != ROSTER_IDX_NONE
                            && (*assist_roster_idx as usize) < 30,
                        ..a
                    });
                }
            }
            GameRecordEventPayload::PassIntercepted { .. } => {
                self.last_pass = None;
                self.last_pass_catch_dist = None;
            }
            GameRecordEventPayload::PossessionEstablished {
                possession_id: _,
                side,
                ..
            } => {
                self.possession = Some((ev.tick, *side));
            }
            _ => {}
        }
    }

    /// Attempts resolved so far, in release order.
    pub fn finish(self) -> Vec<AttemptRecord> {
        self.attempts
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneMix {
    pub attempts: u32,
    pub makes: u32,
    pub assisted_makes: u32,
}

/// Aggregated shot mix over a batch of games. Pure counts plus the assist rate the
/// same games would show under tighter attribution windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ShotMixBreakdown {
    pub fga: u32,
    pub fgm: u32,
    pub tpa: u32,
    pub tpm: u32,
    pub ast: u32,
    pub by_zone: [ZoneMix; 5],
    /// Credited assists by dribble ticks before release: `0`, `1–4`, `5–8`.
    pub ast_by_dribble: [u32; 3],
    /// Credited assists by ticks since the pass was completed: `0–8`, `9–15`, `16–25`.
    pub ast_by_pass_age: [u32; 3],
    /// Attempts by `(value == 3) × nearest-defender bucket`.
    pub attempts_by_def_dist: [[u32; 4]; 2],
    /// Made threes by nearest-defender bucket, split by assisted flag.
    pub made_threes_by_def_dist: [[u32; 2]; 4],
    /// Credited assists by the kind of pass that set up the shot.
    pub ast_by_pass_kind: [u32; 6],
    pub ast_extra_pass: u32,
    /// Three-point attempts and makes that were catch-and-shoot
    /// (no dribble tick after the catch, within the assist pass-age window).
    pub three_catch_and_shoot: [u32; 2],
    /// Assists that survive each `WINDOW_VARIANTS` window.
    pub ast_if_window: [u32; WINDOW_VARIANTS.len()],
    /// Three-point attempts by nearest-defender bucket at the catch × at release.
    pub three_attempts_catch_vs_release: [[u32; 4]; 4],
    /// Three-point attempts and makes by the nearest defender's action at release.
    pub three_attempts_by_def_action: [u32; 21],
    pub made_threes_by_def_action: [u32; 21],
    /// Three-point attempts and makes by possession age (≤ 6 s, 6–14 s, > 14 s)
    /// × nearest-defender bucket at the catch.
    pub three_by_poss_age_and_catch_dist: [[[u32; 4]; 3]; 2],
}

impl ShotMixBreakdown {
    pub fn def_dist_bucket(mm: u16) -> usize {
        DEF_DIST_EDGES_MM.iter().filter(|&&e| mm >= e).count()
    }

    pub fn dribble_bucket(ticks: u8) -> usize {
        match ticks {
            0 => 0,
            1..=4 => 1,
            _ => 2,
        }
    }

    /// `≤ 6 s` (early offense), `6–14 s`, `> 14 s` (late shot clock).
    pub fn poss_age_bucket(ticks: u32) -> usize {
        match ticks {
            0..=60 => 0,
            61..=140 => 1,
            _ => 2,
        }
    }

    pub fn pass_age_bucket(ticks: u32) -> usize {
        match ticks {
            0..=8 => 0,
            9..=15 => 1,
            _ => 2,
        }
    }

    pub fn aggregate<'a>(attempts: impl IntoIterator<Item = &'a AttemptRecord>) -> Self {
        let mut b = Self::default();
        for a in attempts {
            if !a.count_fga {
                continue;
            }
            b.fga += 1;
            let three = a.value == 3;
            b.tpa += u32::from(three);
            b.tpm += u32::from(three && a.made);
            b.fgm += u32::from(a.made);
            let z = &mut b.by_zone[a.zone as usize];
            z.attempts += 1;
            z.makes += u32::from(a.made);
            z.assisted_makes += u32::from(a.assisted);
            let d = Self::def_dist_bucket(a.nearest_def_mm);
            b.attempts_by_def_dist[usize::from(three)][d] += 1;
            if three {
                if let Some(c) = a.catch_dist_mm {
                    b.three_attempts_catch_vs_release[Self::def_dist_bucket(c)][d] += 1;
                }
                if let Some(act) = a.nearest_def_action.filter(|x| (*x as usize) < 21) {
                    b.three_attempts_by_def_action[act as usize] += 1;
                    b.made_threes_by_def_action[act as usize] += u32::from(a.made);
                }
                if let (Some(c), Some(age)) = (a.catch_dist_mm, a.poss_age_ticks) {
                    let (k, j) = (Self::poss_age_bucket(age), Self::def_dist_bucket(c));
                    b.three_by_poss_age_and_catch_dist[0][k][j] += 1;
                    b.three_by_poss_age_and_catch_dist[1][k][j] += u32::from(a.made);
                }
            }
            if three && a.made {
                b.made_threes_by_def_dist[d][usize::from(a.assisted)] += 1;
            }
            if let Some(age) = a.pass_age_ticks {
                if three && a.dribble_ticks == 0 && age <= 25 {
                    b.three_catch_and_shoot[0] += 1;
                    b.three_catch_and_shoot[1] += u32::from(a.made);
                }
            }
            if a.assisted {
                b.ast += 1;
                b.ast_by_dribble[Self::dribble_bucket(a.dribble_ticks)] += 1;
                let age = a.pass_age_ticks.unwrap_or(u32::MAX);
                b.ast_by_pass_age[Self::pass_age_bucket(age)] += 1;
                if let Some(k) = a.pass_kind.filter(|k| (*k as usize) < 6) {
                    b.ast_by_pass_kind[k as usize] += 1;
                }
                b.ast_extra_pass += u32::from(a.extra_pass);
            }
            for (i, &(max_d, max_age)) in WINDOW_VARIANTS.iter().enumerate() {
                if a.assisted && a.dribble_ticks <= max_d && age_ok(a.pass_age_ticks, max_age) {
                    b.ast_if_window[i] += 1;
                }
            }
        }
        b
    }

    /// `ast_pct` the same makes would show under each `WINDOW_VARIANTS` window.
    pub fn ast_pct_if_window(&self) -> [f64; WINDOW_VARIANTS.len()] {
        let mut out = [0.0; WINDOW_VARIANTS.len()];
        for (o, &n) in out.iter_mut().zip(self.ast_if_window.iter()) {
            *o = n as f64 / self.fgm.max(1) as f64;
        }
        out
    }

    pub fn ast_pct(&self) -> f64 {
        self.ast as f64 / self.fgm.max(1) as f64
    }

    pub fn tpa_share(&self) -> f64 {
        self.tpa as f64 / self.fga.max(1) as f64
    }
}

fn age_ok(age: Option<u32>, max_age: u32) -> bool {
    age.is_none_or(|t| t <= max_age)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoops_core::{PlayerFrameSlotV1, ShotTelemetryPublic};

    fn frame(
        tick: u32,
        owner: i8,
        roster: u8,
        ball_state: u8,
        speed_dm_s: i8,
        action: u8,
    ) -> PublicFrameV1 {
        frame_with_defender(tick, owner, roster, ball_state, speed_dm_s, action, None)
    }

    /// Same, with an opponent (roster 20, slot 5) `def_x_mm` away on the x axis.
    fn frame_with_defender(
        tick: u32,
        owner: i8,
        roster: u8,
        ball_state: u8,
        speed_dm_s: i8,
        action: u8,
        def: Option<(i16, u8)>,
    ) -> PublicFrameV1 {
        let mut players = [PlayerFrameSlotV1::inactive(); 10];
        if let Some(slot) = (owner >= 0).then_some(owner as usize) {
            players[slot].roster_idx = roster;
            players[slot].vx_dm_s = speed_dm_s;
            players[slot].visible_action = action;
        }
        if let Some((x, act)) = def {
            players[5].roster_idx = 20;
            players[5].x_mm = x;
            players[5].visible_action = act;
        }
        PublicFrameV1 {
            tick,
            ball_state,
            ball_owner_slot: owner,
            players,
            ..PublicFrameV1::default()
        }
    }

    fn event(tick: u32, payload: GameRecordEventPayload) -> GameRecordEventV1 {
        GameRecordEventV1 {
            event_seq: 0,
            tick,
            game_clock_ds: 0,
            shot_clock_ds: 0,
            quarter: 1,
            payload,
        }
    }

    fn released(
        shot_id: u32,
        shooter: u8,
        value: u8,
        zone: u8,
        def_mm: u16,
    ) -> GameRecordEventPayload {
        GameRecordEventPayload::ShotReleased {
            shot_id,
            shooter_roster_idx: shooter,
            shot_value: value,
            release_zone: zone,
            defender_slot: 0,
            nearest_def_dist_mm: def_mm,
            c_geom_centi: 0,
            release_x_mm: 0,
            release_y_mm: 0,
        }
    }

    fn resolved(shot_id: u32, pts: u8, assist: u8, foul: u8) -> GameRecordEventPayload {
        GameRecordEventPayload::ShotResolved {
            shot_id,
            shooter_roster_idx: 0,
            scorer_team: 0,
            points_awarded: pts,
            outcome_class: 0,
            rim_touched: 0,
            backboard_contact: 0,
            is_blocked: 0,
            blocker_roster_idx: ROSTER_IDX_NONE,
            is_goaltend: 0,
            assist_roster_idx: assist,
            foul_on_shot: foul,
            telemetry: ShotTelemetryPublic::default(),
        }
    }

    #[test]
    fn ledger_tags_catch_and_shoot_dribble_drives_and_unassisted_iso_looks() {
        let mut l = ShotMixLedger::default();
        // 1. Passer 3 → catcher 7, who releases a three without a dribble tick.
        l.on_event(&event(
            100,
            GameRecordEventPayload::PassReleased {
                passer_roster_idx: 3,
                target_roster_idx: 7,
                pass_kind: 1,
                is_extra_pass: 0,
                flight_ticks: 3,
            },
        ));
        // The frame of the catch tick is seen before the catch event, as in the
        // realism loop. The nearest defender was 2.5 m away at the catch, closed
        // to 1.5 m (still closing out) by the release; a held tick (ball state
        // Held) does not count as a dribble tick.
        l.on_frame(&frame_with_defender(103, 7, 7, 0, 0, 0, Some((2500, 14))));
        l.on_event(&event(
            103,
            GameRecordEventPayload::PassCompleted {
                passer_roster_idx: 3,
                catcher_roster_idx: 7,
                bobbled_recovered: 0,
            },
        ));
        l.on_frame(&frame_with_defender(114, 7, 7, 0, 0, 0, Some((1500, 14))));
        l.on_event(&event(115, released(1, 7, 3, 4, 2500)));
        l.on_event(&event(125, resolved(1, 3, 3, 0)));
        // 2. Same pass, but the catcher drives for six moving dribble ticks first.
        l.on_event(&event(
            200,
            GameRecordEventPayload::PassReleased {
                passer_roster_idx: 3,
                target_roster_idx: 7,
                pass_kind: 0,
                is_extra_pass: 0,
                flight_ticks: 3,
            },
        ));
        l.on_event(&event(
            203,
            GameRecordEventPayload::PassCompleted {
                passer_roster_idx: 3,
                catcher_roster_idx: 7,
                bobbled_recovered: 0,
            },
        ));
        for t in 203..209 {
            l.on_frame(&frame(t, 7, 7, BALL_STATE_DRIBBLE, 30, 0));
        }
        l.on_event(&event(210, released(2, 7, 2, 0, 900)));
        l.on_event(&event(212, resolved(2, 2, 3, 0)));
        // 3. Isolation: the owner since a rebound, no pass in between → never assisted.
        l.on_event(&event(
            300,
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx: 9,
                rebound_team: 0,
                is_offensive: 1,
                is_deadball_team_reb: 0,
                scramble_origin: 0,
                new_shot_clock_ds: 0,
            },
        ));
        l.on_frame(&frame(300, 5, 9, 0, 0, 0));
        for t in 301..304 {
            l.on_frame(&frame(t, 5, 9, BALL_STATE_DRIBBLE, 0, ACTION_DRIVE));
        }
        l.on_event(&event(310, released(3, 9, 2, 1, 1500)));
        l.on_event(&event(312, resolved(3, 2, ROSTER_IDX_NONE, 0)));
        // 4. Missed with a foul: no FGA, no assist, excluded from the mix.
        l.on_event(&event(400, released(4, 9, 3, 3, 4000)));
        l.on_event(&event(402, resolved(4, 0, ROSTER_IDX_NONE, 1)));

        let attempts = l.finish();
        assert_eq!(attempts.len(), 4);
        let a1 = &attempts[0];
        assert_eq!(
            (a1.catch_dist_mm, a1.nearest_def_action),
            (Some(2500), Some(14))
        );
        assert_eq!(
            (
                a1.pass_age_ticks,
                a1.dribble_ticks,
                a1.pass_kind,
                a1.assisted
            ),
            (Some(12), 0, Some(1), true)
        );
        let a2 = &attempts[1];
        assert_eq!((a2.dribble_ticks, a2.assisted), (6, true));
        let a3 = &attempts[2];
        assert_eq!(
            (a3.pass_age_ticks, a3.dribble_ticks, a3.assisted),
            (None, 3, false)
        );
        assert!(!attempts[3].count_fga);

        let b = ShotMixBreakdown::aggregate(&attempts);
        assert_eq!((b.fga, b.fgm, b.tpa, b.tpm, b.ast), (3, 3, 1, 1, 2));
        assert_eq!(
            b.by_zone[4],
            ZoneMix {
                attempts: 1,
                makes: 1,
                assisted_makes: 1
            }
        );
        assert_eq!(b.ast_by_dribble, [1, 0, 1]);
        assert_eq!(b.ast_by_pass_age, [1, 1, 0]);
        assert_eq!(b.ast_by_pass_kind, [1, 1, 0, 0, 0, 0]);
        assert_eq!(b.attempts_by_def_dist, [[1, 1, 0, 0], [0, 0, 1, 0]]);
        assert_eq!(b.made_threes_by_def_dist, [[0, 0], [0, 0], [0, 1], [0, 0]]);
        assert_eq!(b.three_catch_and_shoot, [1, 1]);
        // Current window (≤8 dribbles, ≤25 ticks) credits both; (≤3, ≤15) and a
        // no-dribble rule keep the catch-and-shoot only; the short pass-age window
        // (≤10) keeps the drive (age 7) but drops the 12-tick-old catch-and-shoot;
        // (≤3, ≤10) and (≤1, ≤8) drop both.
        assert_eq!(b.ast_if_window, [1, 1, 1, 0, 0]);
        let pct = b.ast_pct_if_window();
        assert!((pct[0] - 1.0 / 3.0).abs() < 1e-12);
        // Catch bucket 2 (2.5 m) × release bucket 2 (engine-measured 2500 mm).
        assert_eq!(
            b.three_attempts_catch_vs_release,
            [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 1, 0], [0, 0, 0, 0]]
        );
        assert_eq!(b.three_attempts_by_def_action[14], 1);
        assert_eq!(b.made_threes_by_def_action[14], 1);
        // No PossessionEstablished seen in this scenario → no possession-age tag.
        assert_eq!(b.three_by_poss_age_and_catch_dist, [[[0; 4]; 3]; 2]);
        assert_eq!(ShotMixBreakdown::poss_age_bucket(60), 0);
        assert_eq!(ShotMixBreakdown::poss_age_bucket(61), 1);
        assert_eq!(ShotMixBreakdown::poss_age_bucket(141), 2);
        assert_eq!(ShotMixBreakdown::def_dist_bucket(999), 0);
        assert_eq!(ShotMixBreakdown::def_dist_bucket(3000), 3);
    }

    #[test]
    fn owner_change_resets_dribble_ticks() {
        let mut l = ShotMixLedger::default();
        l.on_frame(&frame(1, 2, 12, BALL_STATE_DRIBBLE, 40, 0));
        l.on_frame(&frame(2, 2, 12, BALL_STATE_DRIBBLE, 40, 0));
        l.on_frame(&frame(3, -1, 12, 2, 0, 0));
        l.on_frame(&frame(4, 6, 14, BALL_STATE_DRIBBLE, 40, 0));
        l.on_event(&event(5, released(9, 14, 2, 0, 0)));
        l.on_event(&event(6, resolved(9, 2, ROSTER_IDX_NONE, 0)));
        assert_eq!(l.finish()[0].dribble_ticks, 1);
    }
}
