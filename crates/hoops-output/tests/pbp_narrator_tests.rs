//! TacticalPbpNarrator (ARCH §10.5): 30 ds context segments, dead-ball text, #00 labels, and
//! streaming/batch equivalence. Deterministic from the header and the event log only.
use std::path::PathBuf;

use hoops_config::ConfigBundle;
use hoops_core::*;
use hoops_output::pbp_zh::{NarrativeKind, TacticalPbpNarrator};
use hoops_output::{Hps1Header, StreamVisibility};

fn header() -> Hps1Header {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&root.canonicalize().unwrap()).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            777,
            StateHashMode::Disabled,
        )
        .unwrap();
    Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly)
}

fn ev(seq: u64, tick: u32, clock_ds: u16, payload: GameRecordEventPayload) -> GameRecordEventV1 {
    GameRecordEventV1 {
        event_seq: seq,
        tick,
        game_clock_ds: clock_ds,
        shot_clock_ds: 240,
        quarter: 1,
        payload,
    }
}

fn possession(seq: u64, tick: u32, side: u8, handler: u8) -> GameRecordEventV1 {
    ev(
        seq,
        tick,
        2400 - (tick as u16) / 10,
        GameRecordEventPayload::PossessionEstablished {
            possession_id: 1,
            side,
            handler_roster_idx: handler,
            trigger_kind: 0,
            new_shot_clock_ds: 240,
        },
    )
}

fn pass(seq: u64, tick: u32, from: u8, to: u8) -> GameRecordEventV1 {
    ev(
        seq,
        tick,
        2400 - (tick as u16) / 10,
        GameRecordEventPayload::PassReleased {
            passer_roster_idx: from,
            target_roster_idx: to,
            pass_kind: 0,
            is_extra_pass: 0,
            flight_ticks: 3,
        },
    )
}

fn make(seq: u64, tick: u32, shooter: u8, points: u8, assist: u8) -> GameRecordEventV1 {
    ev(
        seq,
        tick,
        2400 - (tick as u16) / 10,
        GameRecordEventPayload::ShotResolved {
            shot_id: 1,
            shooter_roster_idx: shooter,
            scorer_team: 0,
            points_awarded: points,
            outcome_class: 0,
            rim_touched: 0,
            backboard_contact: 0,
            is_blocked: 0,
            blocker_roster_idx: ROSTER_IDX_NONE,
            is_goaltend: 0,
            assist_roster_idx: assist,
            foul_on_shot: 0,
            telemetry: Default::default(),
        },
    )
}

#[test]
fn a_live_possession_segment_names_the_side_the_passes_and_the_assisted_make() {
    let h = header();
    let events = vec![
        possession(1, 10, 0, 0),
        pass(2, 14, 0, 3),
        pass(3, 20, 3, 1),
        make(4, 26, 1, 3, 3),
        possession(5, 60, 1, 15),
    ];
    let segs = TacticalPbpNarrator::narrate(&h, &events);
    assert_eq!(segs.len(), 2);
    let s = &segs[0];
    assert_eq!(s.kind, NarrativeKind::Live);
    assert_eq!((s.start_tick, s.end_tick), (10, 26));
    assert_eq!(s.possession_side, Some(0));
    assert_eq!(s.event_seqs, vec![1, 2, 3, 4]);
    assert!(s.summary.starts_with("主队回合："), "{}", s.summary);
    assert!(s.summary.contains("2 次传导"), "{}", s.summary);
    assert!(
        s.summary.contains("命中 3 分（") && s.summary.contains("助攻）"),
        "{}",
        s.summary
    );
    // The next possession opens its own segment; the second one is flushed by `finish`.
    assert_eq!(segs[1].possession_side, Some(1));
}

#[test]
fn a_live_segment_closes_after_thirty_ticks_and_the_next_one_is_marked_as_continued() {
    let h = header();
    let events = vec![
        possession(1, 10, 0, 0),
        pass(2, 25, 0, 3),
        pass(3, 41, 3, 1), // 31 ticks after the segment start closes the first segment
        make(4, 46, 1, 2, ROSTER_IDX_NONE),
    ];
    let segs = TacticalPbpNarrator::narrate(&h, &events);
    assert_eq!(segs.len(), 2);
    assert_eq!((segs[0].start_tick, segs[0].end_tick), (10, 25));
    assert_eq!(segs[0].event_seqs, vec![1, 2]);
    assert_eq!((segs[1].start_tick, segs[1].end_tick), (41, 46));
    assert!(
        segs[1].summary.starts_with("主队回合（续）："),
        "{}",
        segs[1].summary
    );
    assert!(segs[1].summary.contains("出手不中") || segs[1].summary.contains("命中 2 分"));
    assert_eq!((segs[0].index, segs[1].index), (0, 1));
}

#[test]
fn a_whistle_opens_a_dead_ball_segment_that_closes_when_possession_is_restarted() {
    let h = header();
    let events = vec![
        possession(1, 10, 0, 0),
        ev(
            2,
            100,
            2300,
            GameRecordEventPayload::RefereeInitialCall {
                ruling_id: 9,
                offending_side: 1,
                offender_roster_idx: 16,
                initial_rule_code: RuleCode::FOUL_REACH_COMMON as u16,
            },
        ),
        ev(
            3,
            101,
            2300,
            GameRecordEventPayload::FoulAssessedRecord {
                ruling_id: 9,
                rule_code: RuleCode::FOUL_REACH_COMMON as u16,
                offending_side: 1,
                offender_roster_idx: 16,
                foul_category: 0,
                counts_team_foul: 1,
                resulting_personal_fouls: 2,
                ejected_or_fouled_out_flags: 0,
            },
        ),
        ev(
            4,
            102,
            2300,
            GameRecordEventPayload::DeadTime {
                duration_ds: 75,
                reason_tag: 0,
            },
        ),
        possession(5, 160, 0, 2),
    ];
    let segs = TacticalPbpNarrator::narrate(&h, &events);
    assert_eq!(segs.len(), 2, "{segs:?}");
    assert_eq!(segs[0].kind, NarrativeKind::Live);
    let d = &segs[1];
    assert_eq!(d.kind, NarrativeKind::DeadBall);
    assert_eq!((d.start_tick, d.end_tick), (100, 160));
    assert_eq!(d.event_seqs, vec![2, 3, 4, 5]);
    assert!(
        d.summary.starts_with("死球：裁判鸣哨：客队 "),
        "{}",
        d.summary
    );
    assert!(d.summary.contains("普通打手/拉人犯规"), "{}", d.summary);
    assert!(
        d.summary.contains("；主队 ") && d.summary.contains("掌控球权"),
        "{}",
        d.summary
    );
    // A dead-ball stoppage is not cut by the 30-tick window (it spans 60 ticks here).
    assert!(d.end_tick - d.start_tick > 30);
}

#[test]
fn a_timeout_is_a_dead_ball_segment_with_its_label_and_jersey_00_is_rendered() {
    let mut h = header();
    h.roster[0].jersey_number_code = 100;
    assert_eq!(h.roster[0].display_name, "Jrue Holiday Arch");
    let events = vec![
        possession(1, 10, 0, 0),
        ev(
            2,
            50,
            2350,
            GameRecordEventPayload::TimeoutGranted {
                reason_tag: 0,
                charged_side: 0,
                home_to_rem: 6,
                away_to_rem: 7,
            },
        ),
        possession(3, 80, 0, 0),
    ];
    let segs = TacticalPbpNarrator::narrate(&h, &events);
    assert_eq!(segs.len(), 2, "{segs:?}");
    assert_eq!(segs[1].kind, NarrativeKind::DeadBall);
    assert!(
        segs[1].summary.contains("死球：主队暂停（请求）"),
        "{}",
        segs[1].summary
    );
    assert!(
        segs[1].summary.contains("Jrue Holiday#00"),
        "应保留 00 号并去除受控后缀：{}",
        segs[1].summary
    );
    assert!(!segs[1].summary.contains(" Arch"));
}

#[test]
fn streaming_push_matches_batch_narration() {
    let h = header();
    let events = vec![
        possession(1, 10, 0, 0),
        pass(2, 12, 0, 3),
        make(3, 20, 3, 2, 0),
        possession(4, 40, 1, 15),
        ev(
            5,
            55,
            2300,
            GameRecordEventPayload::DeadTime {
                duration_ds: 165,
                reason_tag: 2,
            },
        ),
        possession(6, 90, 1, 17),
        make(7, 95, 17, 3, ROSTER_IDX_NONE),
    ];
    let batch = TacticalPbpNarrator::narrate(&h, &events);
    let mut n = TacticalPbpNarrator::new();
    let mut streamed = Vec::new();
    for e in &events {
        streamed.extend(n.push(&h, e));
    }
    streamed.extend(n.finish(&h));
    assert_eq!(streamed, batch);
    // Live(1,2,3) | possession-only Live(4) closed by the timeout | DeadBall(5,6) | Live(7).
    assert_eq!(batch.len(), 4, "{batch:?}");
    assert!(
        batch[2].summary.contains("官方强制暂停"),
        "{}",
        batch[2].summary
    );
    assert!(
        !batch[1].summary.contains("（续）"),
        "a stoppage close is not a continuation: {}",
        batch[1].summary
    );
}
