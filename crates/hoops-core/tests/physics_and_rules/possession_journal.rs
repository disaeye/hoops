use crate::common;
use common::make_init_spec;
use hoops_core::journal::*;
use hoops_core::*;

struct Court {
    engine: SimulationEngine,
    journal: PossessionJournal,
    entries: Vec<PossessionJournalEntry>,
    seq: u64,
}

impl Court {
    fn new() -> Self {
        Self {
            engine: SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap(),
            journal: PossessionJournal::default(),
            entries: Vec::new(),
            seq: 1,
        }
    }

    fn tick(
        &mut self,
        clock: u16,
        phase: GamePhase,
        side: Option<CommandSide>,
        payloads: &[GameRecordEventPayload],
    ) {
        let state = &mut self.engine.state;
        let tick = state.sim_tick;
        state.sim_tick += 1;
        state.game_phase = phase;
        state.game_clock_ds = clock;
        state.possession_side = side;
        state.ball.ball_state = if side.is_some() {
            BallState::Held
        } else {
            BallState::Loose
        };
        state.ball.owner_slot = side.map(|s| if s == CommandSide::Home { 0 } else { 5 });
        let events: Vec<_> = payloads
            .iter()
            .map(|payload| {
                let event = GameRecordEventV1 {
                    tick,
                    event_seq: self.seq,
                    game_clock_ds: clock,
                    shot_clock_ds: 240,
                    quarter: 1,
                    payload: payload.clone(),
                };
                self.seq += 1;
                event
            })
            .collect();
        self.entries
            .extend(self.journal.observe_tick(tick, state, &events).unwrap());
    }
}

fn made() -> GameRecordEventPayload {
    GameRecordEventPayload::ShotResolved {
        shot_id: 1,
        shooter_roster_idx: 0,
        scorer_team: 0,
        points_awarded: 3,
        outcome_class: IntendedOutcomeClass::Swish as u8,
        rim_touched: 0,
        backboard_contact: 0,
        is_blocked: 0,
        blocker_roster_idx: 255,
        is_goaltend: 0,
        assist_roster_idx: 1,
        foul_on_shot: 1,
        telemetry: ShotTelemetryPublic::default(),
    }
}

fn missed_ft() -> GameRecordEventPayload {
    GameRecordEventPayload::FreeThrowResolved {
        ft_seq_id: 1,
        shooter_roster_idx: 0,
        team_side: 0,
        made: 0,
        shot_number: 1,
        total_shots: 1,
        is_technical_or_flagrant: 0,
        post_ft_outcome_tag: 1,
        ft_flags: 1,
    }
}

#[test]
fn and_one_miss_and_offensive_board_extend_the_same_possession() {
    use CommandSide::{Away, Home};
    let mut c = Court::new();
    c.tick(100, GamePhase::LiveBall, Some(Home), &[]);
    c.tick(98, GamePhase::FreeThrows, None, &[made()]);
    c.tick(98, GamePhase::ReboundScramble, None, &[missed_ft()]);
    c.tick(
        97,
        GamePhase::LiveBall,
        Some(Home),
        &[GameRecordEventPayload::ReboundSecured {
            rebounder_roster_idx: 0,
            rebound_team: 0,
            is_offensive: 1,
            is_deadball_team_reb: 0,
            scramble_origin: 0,
            new_shot_clock_ds: 140,
        }],
    );
    assert!(c.entries.is_empty());
    c.tick(96, GamePhase::LiveBall, Some(Away), &[]);
    let p = project_possessions(&c.entries, PossessionProjection::NbaStatsStyleV1);
    assert_eq!(p.counted, [1, 0]);
    assert_eq!(
        (
            p.stats[0].points,
            p.stats[0].orb,
            p.stats[0].fta,
            p.stats[0].ftm
        ),
        (3, 1, 1, 0)
    );
}

#[test]
fn amendment_credits_the_original_possession_not_the_current_offense() {
    use CommandSide::{Away, Home};
    let mut c = Court::new();
    c.tick(100, GamePhase::LiveBall, Some(Home), &[made()]);
    c.tick(95, GamePhase::LiveBall, Some(Away), &[]);
    let original = c.entries[0].clone();
    let amendment = |target| GameRecordEventPayload::ScoringEventAmended {
        original_shot_event_seq: target,
        shooter_roster_idx: 0,
        assist_roster_idx: 1,
        team_side: 0,
        amend_kind: 0,
        old_points: 3,
        new_points: 2,
        pts_delta: -1,
        fga_delta: 0,
        fgm_delta: 0,
        tpa_delta: -1,
        tpm_delta: -1,
        ast_delta: 0,
        blocker_roster_idx: 255,
        blk_delta: 0,
    };
    // Carry the journal across the slice boundary, including prior shot attribution.
    let carry = serde_json::to_vec(&c.journal).unwrap();
    c.journal = serde_json::from_slice(&carry).unwrap();
    c.tick(
        94,
        GamePhase::LiveBall,
        Some(Away),
        &[amendment(1), amendment(99)],
    );
    c.tick(0, GamePhase::PeriodBreak, None, &[]);
    let p = project_possessions(&c.entries, PossessionProjection::NbaStatsStyleV1);
    assert_eq!(c.entries[0], original);
    assert_eq!(
        (
            p.rows[0].record.stats[0].points,
            p.rows[0].record.stats[0].tpm
        ),
        (2, 0)
    );
    assert_eq!(p.rows[1].record.stats[0].points, 0);
    assert_eq!(p.unresolved_amendments.len(), 1);
}

#[test]
fn fiba_only_folds_short_played_control_between_same_side_possessions() {
    use CommandSide::{Away, Home};
    let mut c = Court::new();
    c.tick(100, GamePhase::LiveBall, Some(Home), &[]);
    c.tick(99, GamePhase::LiveBall, Some(Away), &[]);
    c.tick(98, GamePhase::LiveBall, Some(Home), &[]);
    c.tick(0, GamePhase::PeriodBreak, None, &[]);
    let standard = project_possessions(&c.entries, PossessionProjection::NbaStatsStyleV1);
    let fiba = project_possessions(&c.entries, PossessionProjection::Fiba2024V2);
    assert_eq!(standard.counted, [2, 1]);
    assert_eq!(fiba.counted, [1, 0]);
    assert_eq!(fiba.rows[0].source_ids, [1, 2, 3]);
}

#[test]
fn pbpstats_short_period_filter_retains_an_unmade_free_throw() {
    use CommandSide::{Away, Home};
    for with_ft in [false, true] {
        let mut c = Court::new();
        c.tick(30, GamePhase::LiveBall, Some(Away), &[]);
        c.tick(20, GamePhase::LiveBall, Some(Home), &[]);
        if with_ft {
            c.tick(1, GamePhase::FreeThrows, None, &[missed_ft()]);
        }
        c.tick(0, GamePhase::PeriodBreak, None, &[]);
        let p = project_possessions(&c.entries, PossessionProjection::PbpStats1311StyleV1);
        assert_eq!(p.counted, [u32::from(with_ft), 1]);
    }
}
