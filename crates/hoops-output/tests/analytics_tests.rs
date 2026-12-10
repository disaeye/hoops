//! Behaviour tests for the per-player analytics cards (HANDOFF §18.1): formulas on synthetic
//! frames/events, non-zero smoke on a real game, and the live own-side visibility filter.
use std::path::PathBuf;

use hoops_core::*;
use hoops_output::analytics::{
    build_coach_findings, project_match_analytics, AnalyticsVisibility, LineupStintRecord,
};
use hoops_output::player_cards::{
    contest_bucket, project_player_cards, PlayerShotZoneCard, RimProtectionCard, ScreenAssistCard,
    TurnoverBreakdown, RIM_CONTEST_MAX_DIST_MM,
};

fn ev(tick: u32, seq: u64, payload: GameRecordEventPayload) -> GameRecordEventV1 {
    GameRecordEventV1 {
        event_seq: seq,
        tick,
        game_clock_ds: 2400,
        shot_clock_ds: 200,
        quarter: 1,
        payload,
    }
}

#[derive(Clone, Copy)]
struct ShotReleaseSpec {
    id: u32,
    tick: u32,
    seq: u64,
    shooter: u8,
    value: u8,
    zone: u8,
    defender_slot: u8,
    dist_mm: u16,
    c_centi: u16,
}

fn shot_released(s: ShotReleaseSpec) -> GameRecordEventV1 {
    ev(
        s.tick,
        s.seq,
        GameRecordEventPayload::ShotReleased {
            shot_id: s.id,
            shooter_roster_idx: s.shooter,
            shot_value: s.value,
            release_zone: s.zone,
            defender_slot: s.defender_slot,
            nearest_def_dist_mm: s.dist_mm,
            c_geom_centi: s.c_centi,
            release_x_mm: 0,
            release_y_mm: 0,
        },
    )
}

fn shot_resolved(id: u32, tick: u32, seq: u64, made: bool, blocker: u8) -> GameRecordEventV1 {
    ev(
        tick,
        seq,
        GameRecordEventPayload::ShotResolved {
            shot_id: id,
            shooter_roster_idx: 0,
            scorer_team: 0,
            points_awarded: if made { 2 } else { 0 },
            outcome_class: 0,
            rim_touched: 0,
            backboard_contact: 0,
            is_blocked: u8::from(blocker != ROSTER_IDX_NONE),
            blocker_roster_idx: blocker,
            is_goaltend: 0,
            assist_roster_idx: ROSTER_IDX_NONE,
            foul_on_shot: 0,
            telemetry: Default::default(),
        },
    )
}

fn turnover(
    tick: u32,
    seq: u64,
    offender: u8,
    code: RuleCode,
    stealer: u8,
    live: u8,
) -> GameRecordEventV1 {
    ev(
        tick,
        seq,
        GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: offender,
            team_side: 0,
            turnover_rule_code: code as u16,
            stealer_roster_idx: stealer,
            is_live_steal: live,
        },
    )
}

fn frame(tick: u32, slots: &[(usize, u8, i16, i16, u8)]) -> PublicFrameV1 {
    let mut players = [PlayerFrameSlotV1::inactive(); 10];
    for &(slot, roster, x, y, flags) in slots {
        players[slot] = PlayerFrameSlotV1 {
            roster_idx: roster,
            x_mm: x,
            y_mm: y,
            vx_dm_s: 0,
            vy_dm_s: 0,
            facing_bin: 0,
            visible_action: 0,
            public_flags: flags,
        };
    }
    PublicFrameV1 {
        tick,
        quarter: 1,
        game_clock_ds: 2400,
        shot_clock_ds: 200,
        game_phase: GamePhase::LiveBall as u8,
        possession_side: CommandSide::Home as u8,
        score_home: 0,
        score_away: 0,
        ball_x_mm: 0,
        ball_y_mm: 0,
        ball_z_mm: 0,
        ball_state: BallState::Dribble as u8,
        ball_owner_slot: 0,
        ball_flags: 0,
        players,
    }
}

#[test]
fn turnover_breakdown_counts_each_rule_category_and_the_live_dead_split() {
    let events = vec![
        turnover(10, 1, 3, RuleCode::VIO_TRAVEL, ROSTER_IDX_NONE, 0),
        turnover(20, 2, 3, RuleCode::VIO_SHOT_CLOCK, ROSTER_IDX_NONE, 0),
        turnover(30, 3, 3, RuleCode::VIO_OOB, 16, 1),
        turnover(40, 4, 3, RuleCode::FOUL_CHARGE, ROSTER_IDX_NONE, 0),
        turnover(50, 5, 3, RuleCode::VIO_BACKCOURT, ROSTER_IDX_NONE, 0),
        turnover(60, 6, 3, RuleCode::VIO_DOUBLE_DRIBBLE, ROSTER_IDX_NONE, 0),
        turnover(70, 7, 3, RuleCode::VIO_5S_INBOUND, ROSTER_IDX_NONE, 0),
        turnover(80, 8, 18, RuleCode::VIO_8S, ROSTER_IDX_NONE, 0),
    ];
    let cards = project_player_cards(&[], &events);
    assert_eq!(cards.turnovers.len(), 2);
    let t = cards.turnovers.iter().find(|t| t.roster_idx == 3).unwrap();
    assert_eq!(t.total, 7);
    assert_eq!(
        t.steals, 1,
        "a live steal by an opponent is a steal even with a non-steal rule code"
    );
    assert_eq!(t.shot_clock, 1);
    assert_eq!(t.backcourt_8s, 1);
    assert_eq!(t.offensive_foul, 1);
    assert_eq!(t.ball_handling, 2);
    assert_eq!(t.other, 1);
    assert_eq!((t.live_ball, t.dead_ball), (1, 6));
}

#[test]
fn shot_zone_cards_split_by_zone_and_qsq_is_the_shared_cell_rate() {
    let mut events = Vec::new();
    let mut seq = 1u64;
    let mut id = 1u32;
    // Player 0: 20 shots, value 2, zone 1, contest B1 -> 12 made. Player 1: same cell, 4 made.
    for (shooter, made) in [(0u8, 12u32), (1u8, 4u32)] {
        for i in 0..20u32 {
            events.push(shot_released(ShotReleaseSpec {
                id,
                tick: 100 + i,
                seq,
                shooter,
                value: 2,
                zone: 1,
                defender_slot: 5,
                dist_mm: 900,
                c_centi: 10,
            }));
            seq += 1;
            events.push(shot_resolved(id, 101 + i, seq, i < made, ROSTER_IDX_NONE));
            seq += 1;
            id += 1;
        }
    }
    // Player 0 also takes one three in zone 4 that is blocked.
    events.push(shot_released(ShotReleaseSpec {
        id,
        tick: 400,
        seq,
        shooter: 0,
        value: 3,
        zone: 4,
        defender_slot: 5,
        dist_mm: 300,
        c_centi: 80,
    }));
    events.push(shot_resolved(id, 401, seq + 1, false, 15));
    let cards = project_player_cards(&[], &events);
    let a = cards.shot_zones.iter().find(|c| c.roster_idx == 0).unwrap();
    let b = cards.shot_zones.iter().find(|c| c.roster_idx == 1).unwrap();
    assert_eq!((a.fga_total, a.fgm_total, a.points), (21, 12, 24));
    assert_eq!((a.fga[1], a.fgm[1]), (20, 12));
    assert_eq!((a.fga[4], a.fgm[4]), (1, 0));
    assert_eq!((a.three_fga, a.blocked), (1, 1));
    let cell = 16.0 / 40.0;
    assert!((b.qsq - cell).abs() < 1e-9, "b.qsq {:?}", b.qsq);
    // a.qsq averages the two-point cell (16/40) with the single blocked three's cell (0/1).
    let a_qsq = (20.0 * cell + 0.0) / 21.0;
    assert!((a.qsq - a_qsq).abs() < 1e-9);
    assert!((a.fg_pct - 12.0 / 21.0).abs() < 1e-9);
    assert!((a.qsq_diff - (12.0 / 21.0 - a_qsq)).abs() < 1e-9);
    assert!((b.qsq_diff - (0.2 - cell)).abs() < 1e-9);
    assert_eq!(contest_bucket(0), 0);
    assert_eq!(contest_bucket(24), 0);
    assert_eq!(contest_bucket(25), 1);
    assert_eq!(contest_bucket(54), 1);
    assert_eq!(contest_bucket(55), 2);
}

#[test]
fn a_screener_within_range_before_a_make_gets_a_screen_assist_but_a_far_one_does_not() {
    const FLAG: u8 = 0x02;
    let frames = vec![
        // tick 100: player 1 sets a screen 1.5 m from the shooter (slot 0).
        frame(
            100,
            &[(0, 0, 0, 0, 0), (1, 1, 1500, 0, FLAG), (5, 15, 9000, 0, 0)],
        ),
        frame(
            110,
            &[(0, 0, 0, 0, 0), (1, 1, 1500, 0, FLAG), (5, 15, 9000, 0, 0)],
        ),
        // tick 300: player 2 is 6 m away; no screen assist for the make at 310.
        frame(
            300,
            &[(0, 0, 0, 0, 0), (2, 2, 6000, 0, FLAG), (5, 15, 9000, 0, 0)],
        ),
        frame(
            310,
            &[(0, 0, 0, 0, 0), (2, 2, 6000, 0, FLAG), (5, 15, 9000, 0, 0)],
        ),
    ];
    let events = vec![
        shot_released(ShotReleaseSpec {
            id: 1,
            tick: 110,
            seq: 1,
            shooter: 0,
            value: 3,
            zone: 4,
            defender_slot: 5,
            dist_mm: 2000,
            c_centi: 10,
        }),
        shot_resolved(1, 112, 2, true, ROSTER_IDX_NONE),
        shot_released(ShotReleaseSpec {
            id: 2,
            tick: 310,
            seq: 3,
            shooter: 0,
            value: 2,
            zone: 0,
            defender_slot: 5,
            dist_mm: 2000,
            c_centi: 10,
        }),
        shot_resolved(2, 312, 4, true, ROSTER_IDX_NONE),
    ];
    let cards = project_player_cards(&frames, &events);
    assert_eq!(cards.screen_assists.len(), 1);
    assert_eq!(cards.screen_assists[0].roster_idx, 1);
    assert_eq!(
        (
            cards.screen_assists[0].screen_assists,
            cards.screen_assists[0].screen_assist_pts
        ),
        (1, 3)
    );
}

#[test]
fn screen_assist_windows_keep_inclusive_boundaries_and_do_not_cross_gaps() {
    let screen = |tick, roster| frame(tick, &[(0, 0, 0, 0, 0), (1, roster, 1500, 0, 2)]);
    let frames = vec![
        screen(64, 1),  // out of range for the release at 100
        screen(65, 2),  // inclusive lower bound, no frame on the release tick
        screen(200, 3), // outside the release at 250; the window is empty
        screen(300, 4), // duplicate ticks: last eligible frame wins
        screen(300, 5),
        screen(301, 6), // after the last release
    ];
    let mut events = Vec::new();
    for (i, tick) in [1, 100, 250, 300].into_iter().enumerate() {
        let id = i as u32 + 1;
        events.push(shot_released(ShotReleaseSpec {
            id,
            tick,
            seq: u64::from(id) * 2,
            shooter: 0,
            value: 2,
            zone: 1,
            defender_slot: 5,
            dist_mm: 2000,
            c_centi: 10,
        }));
        events.push(shot_resolved(
            id,
            tick,
            u64::from(id) * 2 + 1,
            true,
            ROSTER_IDX_NONE,
        ));
    }
    let cards = project_player_cards(&frames, &events);
    assert_eq!(
        cards
            .screen_assists
            .iter()
            .map(|card| (card.roster_idx, card.screen_assists))
            .collect::<Vec<_>>(),
        [(2, 1), (5, 1)]
    );
}

#[test]
fn putbacks_keep_first_same_tick_release_order_and_rebound_boundary() {
    let frames: Vec<_> = [100, 200, 300, 400]
        .into_iter()
        .map(|tick| frame(tick, &[(0, 0, 0, 0, 0), (1, 1, 1500, 0, 2)]))
        .collect();
    let release = |id, tick, seq| {
        shot_released(ShotReleaseSpec {
            id,
            tick,
            seq,
            shooter: 0,
            value: 2,
            zone: 1,
            defender_slot: 5,
            dist_mm: 2000,
            c_centi: 10,
        })
    };
    let rebound = |tick, seq| {
        ev(
            tick,
            seq,
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx: 0,
                rebound_team: 0,
                is_offensive: 1,
                is_deadball_team_reb: 0,
                scramble_origin: 0,
                new_shot_clock_ds: 140,
            },
        )
    };
    let events = vec![
        release(1, 100, 1),
        rebound(100, 2),
        release(2, 100, 3), // neither is a putback
        shot_resolved(2, 101, 4, true, ROSTER_IDX_NONE),
        rebound(200, 5),
        release(3, 200, 6), // rebound before release: putback
        shot_resolved(3, 201, 7, true, ROSTER_IDX_NONE),
        rebound(290, 8),
        release(4, 300, 9), // exactly 10 ticks: putback
        shot_resolved(4, 301, 10, true, ROSTER_IDX_NONE),
        rebound(389, 11),
        release(5, 400, 12), // 11 ticks: not a putback
        shot_resolved(5, 401, 13, true, ROSTER_IDX_NONE),
    ];
    let cards = project_player_cards(&frames, &events);
    assert_eq!(
        cards.screen_assists,
        [ScreenAssistCard {
            roster_idx: 1,
            screen_assists: 2,
            screen_assist_pts: 4
        }]
    );
    // Shuffled input (not used by archive playback): the legacy scan stops at
    // its first later event, so keep its behaviour instead of sorting the events.
    let mut unordered = events;
    unordered.swap(0, 3);
    let cards = project_player_cards(&frames, &unordered);
    assert_eq!(
        cards.screen_assists,
        [ScreenAssistCard {
            roster_idx: 1,
            screen_assists: 2,
            screen_assist_pts: 4
        }]
    );
}

#[test]
fn rim_protection_compares_each_defenders_contested_rim_rate_to_the_rest_of_the_team() {
    let frames = vec![frame(
        100,
        &[(0, 0, 0, 0, 0), (5, 15, 500, 0, 0), (6, 16, 500, 0, 0)],
    )];
    let mut events = Vec::new();
    let mut seq = 1u64;
    let mut id = 1u32;
    // Defender 15 concedes 5/10 contested rim shots; defender 16 concedes 1/10.
    for (def_slot, made) in [(5u8, 5u32), (6u8, 1u32)] {
        for i in 0..10u32 {
            events.push(shot_released(ShotReleaseSpec {
                id,
                tick: 100,
                seq,
                shooter: 0,
                value: 2,
                zone: 0,
                defender_slot: def_slot,
                dist_mm: 1000,
                c_centi: 10,
            }));
            seq += 1;
            events.push(shot_resolved(id, 101, seq, i < made, ROSTER_IDX_NONE));
            seq += 1;
            id += 1;
        }
    }
    // One rim shot with the nearest defender far away is not a contested rim attempt.
    events.push(shot_released(ShotReleaseSpec {
        id,
        tick: 100,
        seq,
        shooter: 0,
        value: 2,
        zone: 0,
        defender_slot: 5,
        dist_mm: RIM_CONTEST_MAX_DIST_MM + 1,
        c_centi: 10,
    }));
    events.push(shot_resolved(id, 101, seq + 1, true, ROSTER_IDX_NONE));
    // The blocker gets credit independently of the nearest defender at release.
    events.push(shot_released(ShotReleaseSpec {
        id: id + 1,
        tick: 100,
        seq: seq + 2,
        shooter: 0,
        value: 2,
        zone: 0,
        defender_slot: 5,
        dist_mm: RIM_CONTEST_MAX_DIST_MM + 1,
        c_centi: 10,
    }));
    events.push(shot_resolved(id + 1, 101, seq + 3, false, 17));
    let cards = project_player_cards(&frames, &events);
    let blocker = cards
        .rim_protection
        .iter()
        .find(|c| c.roster_idx == 17)
        .unwrap();
    assert_eq!((blocker.blocks, blocker.rim_fga_contested), (1, 0));
    let d15 = cards
        .rim_protection
        .iter()
        .find(|c| c.roster_idx == 15)
        .unwrap();
    let d16 = cards
        .rim_protection
        .iter()
        .find(|c| c.roster_idx == 16)
        .unwrap();
    assert_eq!(d15.rim_fga_contested, 10);
    assert!((d15.rim_fg_pct_allowed - 0.5).abs() < 1e-9);
    assert!((d15.team_rim_fg_pct_other - 0.1).abs() < 1e-9);
    assert!((d15.deterrence - (-0.4)).abs() < 1e-9);
    assert!((d16.deterrence - 0.4).abs() < 1e-9);
    assert_eq!(
        cards
            .rim_protection
            .iter()
            .map(|c| c.rim_fga_contested)
            .sum::<u16>(),
        20
    );
}

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

fn real_game(seed: u64) -> (MatchInitSpecV2, VecSimSink) {
    let bundle = hoops_config::ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            seed,
            StateHashMode::Disabled,
        )
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..600_000 {
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        if !matches!(st, StepStatus::TickCompleted { .. }) {
            break;
        }
    }
    (spec, sink)
}

#[test]
fn real_game_cards_reconcile_with_the_event_log_and_visibility_filters_sides() {
    let (spec, sink) = real_game(33);
    let turnovers_in_log = sink
        .events
        .iter()
        .filter(|e| matches!(e.payload, GameRecordEventPayload::TurnoverCommitted { .. }))
        .count();
    let shots_in_log = sink
        .events
        .iter()
        .filter(|e| matches!(e.payload, GameRecordEventPayload::ShotReleased { .. }))
        .count();
    let full = project_match_analytics(
        &spec,
        &sink.public_frames,
        None,
        &sink.events,
        AnalyticsVisibility::PostGameFull,
    );
    assert_eq!(
        full.turnovers.iter().map(|t| t.total).sum::<u16>() as usize,
        turnovers_in_log
    );
    assert_eq!(
        full.shot_zones.iter().map(|c| c.fga_total).sum::<u16>() as usize,
        shots_in_log
    );
    assert!(full
        .shot_zones
        .iter()
        .any(|c| c.qsq > 0.0 && c.qsq_diff != 0.0));
    assert!(
        full.screen_assists
            .iter()
            .map(|c| c.screen_assists)
            .sum::<u16>()
            > 0
    );
    assert!(
        full.rim_protection
            .iter()
            .map(|c| c.rim_fga_contested)
            .sum::<u16>()
            > 0
    );
    for roster_idx in 0..30 {
        let blocks_in_log = sink
            .events
            .iter()
            .filter(|e| {
                matches!(e.payload,
                    GameRecordEventPayload::ShotResolved { blocker_roster_idx, is_blocked, .. }
                        if blocker_roster_idx == roster_idx && is_blocked != 0
                )
            })
            .count();
        let card_blocks = full
            .rim_protection
            .iter()
            .find(|c| c.roster_idx == roster_idx)
            .map_or(0, |c| c.blocks);
        assert_eq!(
            usize::from(card_blocks),
            blocks_in_log,
            "roster {roster_idx}"
        );
    }
    assert!(
        !full.findings.is_empty(),
        "a real game yields at least one structured finding"
    );
    for f in &full.findings {
        assert!(!f.code.is_empty() && !f.text.is_empty() && !f.metric.is_empty());
    }
    let steals: u16 = full.turnovers.iter().map(|t| t.steals).sum();
    let non_steals: u16 = full
        .turnovers
        .iter()
        .map(|t| t.shot_clock + t.backcourt_8s + t.offensive_foul + t.ball_handling + t.other)
        .sum();
    // Steals are rare in the engine today (≈ 0.2 per game over 20 seeded games),
    // so a single-seed game may legitimately have none: reconcile the steal count
    // against the log instead of demanding one, and require the other categories.
    let steals_in_log = sink
        .events
        .iter()
        .filter(|e| {
            matches!(
                &e.payload,
                GameRecordEventPayload::TurnoverCommitted {
                    is_live_steal: 1,
                    stealer_roster_idx,
                    ..
                } if *stealer_roster_idx != hoops_core::ROSTER_IDX_NONE
            )
        })
        .count();
    assert_eq!(
        steals as usize, steals_in_log,
        "steals reconcile with the log"
    );
    assert!(
        non_steals > 0,
        "a real game has other turnovers ({non_steals})"
    );

    let own = project_match_analytics(
        &spec,
        &sink.public_frames,
        None,
        &sink.events,
        AnalyticsVisibility::PublicLiveOwnSide(CommandSide::Home),
    );
    let only_home = |rs: &[u8]| rs.iter().all(|r| usize::from(*r) < 15);
    assert!(only_home(
        &own.turnovers
            .iter()
            .map(|t| t.roster_idx)
            .collect::<Vec<_>>()
    ));
    assert!(only_home(
        &own.shot_zones
            .iter()
            .map(|c| c.roster_idx)
            .collect::<Vec<_>>()
    ));
    assert!(only_home(
        &own.screen_assists
            .iter()
            .map(|c| c.roster_idx)
            .collect::<Vec<_>>()
    ));
    assert!(only_home(
        &own.rim_protection
            .iter()
            .map(|c| c.roster_idx)
            .collect::<Vec<_>>()
    ));
    assert!(
        own.findings.is_empty(),
        "structured findings are post-game only"
    );

    // Findings are deterministic for the same inputs.
    let again = build_coach_findings(
        &full.stints,
        &full.turnovers,
        &full.shot_zones,
        &full.rim_protection,
        &full.screen_assists,
    );
    assert_eq!(again, full.findings);
}

#[test]
fn coach_findings_fire_on_constructed_threshold_crossings() {
    let stints = vec![LineupStintRecord {
        side: 0,
        lineup_roster_indices: [0, 1, 2, 3, 4],
        off_poss: 12,
        def_poss: 10,
        net_rtg: -14.0,
        ..LineupStintRecord::default()
    }];
    let turnovers = vec![TurnoverBreakdown {
        roster_idx: 0,
        steals: 6,
        total: 10,
        live_ball: 6,
        ..TurnoverBreakdown::default()
    }];
    let shot_zones = vec![PlayerShotZoneCard {
        roster_idx: 1,
        fga_total: 12,
        fg_pct: 0.30,
        qsq: 0.45,
        qsq_diff: -0.15,
        ..PlayerShotZoneCard::default()
    }];
    let rim = vec![RimProtectionCard {
        roster_idx: 5,
        rim_fga_contested: 12,
        rim_fg_pct_allowed: 0.7,
        team_rim_fg_pct_other: 0.5,
        deterrence: -0.2,
        ..RimProtectionCard::default()
    }];
    let screens = vec![ScreenAssistCard {
        roster_idx: 3,
        screen_assists: 4,
        screen_assist_pts: 9,
    }];
    let findings = build_coach_findings(&stints, &turnovers, &shot_zones, &rim, &screens);
    let codes: Vec<&str> = findings.iter().map(|f| f.code.as_str()).collect();
    for expected in [
        "lineup_net_negative",
        "turnover_share_steals",
        "shot_quality_below_expected",
        "rim_protection_weak",
        "screener_usage",
    ] {
        assert!(codes.contains(&expected), "missing {expected} in {codes:?}");
    }
    let steal = findings
        .iter()
        .find(|f| f.code == "turnover_share_steals")
        .unwrap();
    assert!((steal.value - 0.6).abs() < 1e-9);
    // Below the thresholds nothing fires.
    let quiet = build_coach_findings(
        &[LineupStintRecord {
            off_poss: 3,
            net_rtg: -30.0,
            ..LineupStintRecord::default()
        }],
        &[turnovers[0].clone()],
        &[PlayerShotZoneCard {
            fga_total: 5,
            qsq_diff: -0.3,
            ..PlayerShotZoneCard::default()
        }],
        &[RimProtectionCard {
            rim_fga_contested: 4,
            deterrence: -0.3,
            ..RimProtectionCard::default()
        }],
        &[ScreenAssistCard {
            screen_assists: 1,
            ..ScreenAssistCard::default()
        }],
    );
    assert_eq!(
        quiet.len(),
        1,
        "only the 60% steal share clears its threshold: {quiet:?}"
    );
}
