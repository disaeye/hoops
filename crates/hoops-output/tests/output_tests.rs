use std::fs;
use std::path::PathBuf;

use hoops_config::ConfigBundle;
use hoops_core::*;
use hoops_output::*;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn pbp_and_narrative_hide_only_builtin_archetype_markers() {
    let bundle = ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "bay_motion_split",
            101,
            StateHashMode::Disabled,
        )
        .unwrap();
    let h = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let raw = h.to_bytes();
    assert_eq!(h.roster[0].display_name, "Jrue Holiday Arch");
    let event = GameRecordEventV1 {
        event_seq: 1,
        tick: 10,
        game_clock_ds: 6500,
        shot_clock_ds: 240,
        quarter: 1,
        payload: GameRecordEventPayload::JumpBallTapped {
            tip_winner_side: 0,
            tapper_roster_idx: 0,
            ball_tapped: 1,
        },
    };
    assert!(render_event_zh(&h, &event).contains("Jrue Holiday#4"));
    assert!(
        TacticalPbpNarrator::narrate(&h, std::slice::from_ref(&event))[0]
            .summary
            .contains("Jrue Holiday#4")
    );
    assert_eq!(h.to_bytes(), raw);
    assert_eq!(Hps1Header::from_bytes(&raw).unwrap(), h);
    let mut custom = h;
    custom.roster[0].player_id = "custom_player".to_owned();
    custom.roster[0].display_name = "Jordan Arch".to_owned();
    custom.roster[0].jersey_number_code = 100;
    assert!(render_event_zh(&custom, &event).contains("Jordan Arch#00"));
}

#[test]
fn pass_kind_pbp_and_wire_bytes_preserve_legacy_codes() {
    let bundle = ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "bay_motion_split",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let header = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    for (pass_kind, zh) in [
        "胸前直传",
        "击地传球",
        "高吊传球",
        "长传快下",
        "传球",
        "手递手传球",
    ]
    .into_iter()
    .enumerate()
    {
        let pass_kind = pass_kind as u8;
        let event = GameRecordEventV1 {
            event_seq: 1,
            tick: 10,
            game_clock_ds: 6500,
            shot_clock_ds: 240,
            quarter: 1,
            payload: GameRecordEventPayload::PassReleased {
                passer_roster_idx: 0,
                target_roster_idx: 1,
                pass_kind,
                is_extra_pass: 0,
                flight_ticks: 2,
            },
        };
        let mut raw = event.to_bytes();
        assert_eq!(&raw[20..], &[0, 1, pass_kind, 0, 2, 0]);
        assert_eq!(
            GameRecordEventV1::read_le(&mut CanonicalReader::new(&raw)).unwrap(),
            event
        );
        assert!(render_event_zh(&header, &event)
            .ends_with(&format!("Jrue Holiday#4 {zh}给 Derrick White#9")));
        raw[22] = 6;
        assert!(matches!(
            GameRecordEventV1::read_le(&mut CanonicalReader::new(&raw)),
            Err(DecodeError::InvalidEnumValue {
                field: "PassReleased.pass_kind",
                value: 6
            })
        ));
    }
}

#[test]
fn missed_shot_out_of_bounds_uses_team_context_not_player_blame() {
    let bundle = ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "bay_motion_split",
            311,
            StateHashMode::Disabled,
        )
        .unwrap();
    let header = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
        prior_offense: CommandSide::Home,
    });
    engine.state.scramble_ticks = 25;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    engine.state.ball.last_touched_by_slot = None;
    engine.state.ball.position_m = [0.0, engine.geom.half_width_m + 0.30, 0.10];
    hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 300, Some(120));
    let mut commands = Vec::new();
    for _ in 0..14 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    }
    let mut ctx = PbpZhContext::default();
    let mut boxscore = LiveBoxScoreState::from_init_spec(&spec);
    let mut lines = Vec::new();
    for evt in &sink.events {
        let raw = evt.to_bytes();
        lines.push(ctx.render(&header, evt));
        assert_eq!(evt.to_bytes(), raw);
        boxscore.apply_event(evt);
    }
    assert!(
        lines
            .iter()
            .any(|s| s.contains("投篮不中，球出界；客队获团队篮板并发球")),
        "{lines:?}"
    );
    assert!(lines.iter().any(|s| s.contains("可申请挑战，尚未发起")));
    assert!(!lines
        .iter()
        .any(|s| s.contains("Jrue Holiday#4 出界违例") || s.contains("发起录像挑战")));
    assert_eq!(boxscore.home.tov, 0);
    assert_eq!(boxscore.players[0].tov, 0);
    assert!(sink.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::RulingFinalized {
            final_rule_code: 1,
            resulting_possession_side: 1,
            new_shot_clock_ds: 240,
            ..
        }
    )));
    let segments = TacticalPbpNarrator::narrate(&header, &sink.events);
    assert!(
        segments
            .iter()
            .any(|s| s.summary.contains("投篮不中，球出界；客队获团队篮板并发球")),
        "{segments:?}"
    );

    let violation = sink
        .events
        .iter()
        .find(|e| {
            matches!(
                e.payload,
                GameRecordEventPayload::ViolationTriggered { rule_code: 1, .. }
            )
        })
        .unwrap();
    assert!(render_event_zh(&header, violation).ends_with("球出界"));
    let mut turnover = violation.clone();
    turnover.event_seq = 1;
    turnover.payload = GameRecordEventPayload::TurnoverCommitted {
        offender_roster_idx: 0,
        team_side: 0,
        turnover_rule_code: 1,
        stealer_roster_idx: 0xff,
        is_live_steal: 0,
    };
    let mut fresh_box = LiveBoxScoreState::from_init_spec(&spec);
    fresh_box.apply_event(&turnover);
    assert!(render_event_zh(&header, &turnover).contains("Jrue Holiday#4 失误（出界违例）"));
    assert_eq!(fresh_box.players[0].tov, 1);

    let mut changed = sink.events.clone();
    let finalized = changed
        .iter_mut()
        .find(|e| {
            matches!(
                e.payload,
                GameRecordEventPayload::RulingFinalized {
                    final_rule_code: 1,
                    ..
                }
            )
        })
        .unwrap();
    let GameRecordEventPayload::RulingFinalized {
        ruling_id,
        resulting_possession_side,
        ..
    } = &mut finalized.payload
    else {
        unreachable!()
    };
    let original_ruling = *ruling_id;
    *resulting_possession_side = 0;
    let mut unrelated_final = finalized.clone();
    if let GameRecordEventPayload::RulingFinalized { ruling_id, .. } = &mut unrelated_final.payload
    {
        *ruling_id = original_ruling + 1;
    }
    let final_idx = changed.iter().position(|e| matches!(e.payload, GameRecordEventPayload::RulingFinalized { ruling_id, .. } if ruling_id == original_ruling)).unwrap();
    let mut changed_pbp = PbpZhContext::default();
    for e in &changed[..final_idx] {
        changed_pbp.render(&header, e);
    }
    assert!(!changed_pbp
        .render(&header, &unrelated_final)
        .contains("改判"));
    assert!(changed_pbp
        .render(&header, &changed[final_idx])
        .contains("出界裁决改判：由主队发球"));
    let changed_summary = TacticalPbpNarrator::narrate(&header, &changed);
    assert!(changed_summary
        .iter()
        .any(|s| s.summary.contains("出界裁决改判：由主队发球")));
    assert!(!changed_summary
        .iter()
        .any(|s| s.summary.contains("客队获团队篮板并发球")));
}

#[test]
fn test_hps1_public_only_rejects_private_dicts_and_raw_roundtrip() {
    let bundle = ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "bay_motion_split",
            101,
            StateHashMode::Disabled,
        )
        .unwrap();

    let mut hdr_pub = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let pub_bytes = hdr_pub.to_bytes();
    assert_eq!(Hps1Header::from_bytes(&pub_bytes).unwrap(), hdr_pub);

    // Injecting private play_dict in PublicOnly stream must be rejected with PrivateDictInPublicStream
    hdr_pub.play_dict.push((0, "secret_play".to_owned()));
    let bad_bytes = hdr_pub.to_bytes();
    assert!(matches!(
        Hps1Header::from_bytes(&bad_bytes),
        Err(DecodeError::PrivateDictInPublicStream)
    ));

    let hdr_auth = Hps1Header::from_init_spec(&spec, StreamVisibility::AuthoritativeFull);
    let catalog = spec
        .tactical_catalog
        .as_ref()
        .expect("production action catalog");
    let expected_actions: Vec<_> = catalog
        .actions
        .iter()
        .map(|action| (action.action_id, action.name.as_str().to_owned()))
        .collect();
    assert!(!expected_actions.is_empty());
    assert_eq!(hdr_auth.play_dict, expected_actions);
    let expected_rules: Vec<_> = spec
        .defenses
        .iter()
        .flat_map(|plan| &plan.pnr_rules)
        .enumerate()
        .map(|(i, rule)| (i as u16, rule.rule_id.as_str().to_owned()))
        .collect();
    assert_eq!(hdr_auth.def_dict, expected_rules);
}

#[test]
fn test_soa_zstd_chunking_half_split_seek_slice_and_golden_vectors() {
    let root = repo_root();
    let bundle = ConfigBundle::load_from_dir(&root.join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            777,
            StateHashMode::PerTickRolling,
        )
        .unwrap();

    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..700 {
        let _ = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
    }

    let hdr = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let zstd_bytes = encode_soa_zstd_archive(&hdr, &sink.public_frames, &sink.events, 3).unwrap();
    let decoded = decode_soa_zstd_archive(&zstd_bytes).unwrap();
    assert_eq!(decoded.header, hdr);
    assert_eq!(decoded.frames, sink.public_frames);
    assert_eq!(decoded.events, sink.events);
    // > 600 ticks -> >= 2 chunks in SeekIndexFooterV1
    assert!(decoded.seek_index.len() >= 2);

    // 按 600 帧封口的分块归档增量拼装后与整体编码逐字节一致；tick 重叠的分块被拒收
    let mut assembled = Vec::new();
    {
        let mut assembler = SoaArchiveAssembler::new(&hdr, &mut assembled).unwrap();
        for chunk_frames in sink.public_frames.chunks(CHUNK_MAX_TICKS) {
            let t_start = chunk_frames[0].tick;
            let t_end = chunk_frames[chunk_frames.len() - 1].tick;
            let chunk_events: Vec<GameRecordEventV1> = sink
                .events
                .iter()
                .filter(|event| event.tick >= t_start && event.tick <= t_end)
                .cloned()
                .collect();
            let chunk_archive =
                encode_soa_zstd_archive(&hdr, chunk_frames, &chunk_events, 3).unwrap();
            assembler.append_chunk_archive(&chunk_archive).unwrap();
            if t_start == 0 {
                assert!(matches!(
                    assembler.append_chunk_archive(&chunk_archive),
                    Err(OutputError::Decode(DecodeError::FrameSequenceGap {
                        expected: 600,
                        got: 0
                    }))
                ));
            }
        }
        assembler.finish().unwrap();
    }
    assert_eq!(assembled, zstd_bytes);

    let range = 590..=620;
    let window = decode_soa_zstd_archive_range(&zstd_bytes, *range.start(), *range.end()).unwrap();
    let expected_frames: Vec<_> = sink
        .public_frames
        .iter()
        .filter(|frame| range.contains(&frame.tick))
        .copied()
        .collect();
    let expected_events: Vec<_> = sink
        .events
        .iter()
        .filter(|event| range.contains(&event.tick))
        .cloned()
        .collect();
    assert_eq!(window.header, hdr);
    assert_eq!(window.frames, expected_frames);
    assert_eq!(window.events, expected_events);

    // Forced small max_raw_chunk_bytes exercises half-chunk split path cleanly
    let split_bytes =
        encode_soa_zstd_archive_with_limit(&hdr, &sink.public_frames, &sink.events, 3, 25_000)
            .unwrap();
    let decoded_split = decode_soa_zstd_archive(&split_bytes).unwrap();
    assert_eq!(decoded_split.frames, sink.public_frames);
    assert!(decoded_split.seek_index.len() > decoded.seek_index.len());

    // Extract slice (?from_tick=610&after_event_seq=last_seq_at_600)
    let cut_seq = sink
        .events
        .iter()
        .filter(|e| e.tick < 610)
        .map(|e| e.event_seq)
        .max()
        .unwrap_or(0);
    let (_, slice_f, slice_e) = extract_archive_slice(&zstd_bytes, 610, cut_seq).unwrap();
    assert!(slice_f.iter().all(|f| f.tick >= 610));
    assert!(slice_e.iter().all(|e| e.event_seq > cut_seq));

    let fixtures_dir = root.join("crates/hoops-output/tests/fixtures");
    let golden_frame = &sink.public_frames[10];
    let golden_frame_bin = golden_frame.to_bytes();
    let golden_frame_json = serde_json::to_string_pretty(golden_frame).unwrap();

    // Small 10-tick archive golden fixture + JSON reference for JS Zstd or Node decode
    let small_frames = &sink.public_frames[..10];
    let last_t = small_frames.last().unwrap().tick;
    let small_events: Vec<GameRecordEventV1> = sink
        .events
        .iter()
        .filter(|e| e.tick <= last_t)
        .cloned()
        .collect();
    let small_archive = encode_soa_zstd_archive(&hdr, small_frames, &small_events, 3).unwrap();
    let summary_json = serde_json::json!({
        "header": hdr,
        "frames": small_frames,
        "events": small_events,
    });
    let summary_json_str = serde_json::to_string_pretty(&summary_json).unwrap();
    if std::env::var("HOOPS_UPDATE_OUTPUT_GOLDEN").as_deref() == Ok("1") {
        // Explicit maintenance path only; default test runs verify existing golden fixtures.
        fs::create_dir_all(&fixtures_dir).unwrap();
        fs::write(fixtures_dir.join("frame_v1_golden.bin"), golden_frame_bin).unwrap();
        fs::write(
            fixtures_dir.join("frame_v1_golden.json"),
            &golden_frame_json,
        )
        .unwrap();
        fs::write(
            fixtures_dir.join("archive_soa_zstd_v1_golden.hframes.zst"),
            &small_archive,
        )
        .unwrap();
        fs::write(
            fixtures_dir.join("archive_soa_zstd_v1_golden.json"),
            &summary_json_str,
        )
        .unwrap();
    } else {
        assert_eq!(
            fs::read(fixtures_dir.join("frame_v1_golden.bin")).unwrap(),
            golden_frame_bin.as_slice()
        );
        assert_eq!(
            fs::read_to_string(fixtures_dir.join("frame_v1_golden.json")).unwrap(),
            golden_frame_json
        );
        let existing_zst =
            fs::read(fixtures_dir.join("archive_soa_zstd_v1_golden.hframes.zst")).unwrap();
        if existing_zst != small_archive {
            let dec_existing = decode_soa_zstd_archive(&existing_zst).unwrap();
            let dec_current = decode_soa_zstd_archive(&small_archive).unwrap();
            assert_eq!(dec_existing.header, dec_current.header);
            assert_eq!(dec_existing.frames, dec_current.frames);
            assert_eq!(dec_existing.events, dec_current.events);
        }
        assert_eq!(
            fs::read_to_string(fixtures_dir.join("archive_soa_zstd_v1_golden.json")).unwrap(),
            summary_json_str
        );
    }
}

#[test]
fn same_tick_scoring_amendment_matches_projected_boxscore() {
    let mut boxscore = LiveBoxScoreState::default();
    let frame = PublicFrameV1 {
        tick: 20,
        score_home: 0,
        score_away: 0,
        ball_flags: 0,
        ..PublicFrameV1::default()
    };

    // A made field goal and its FIBA review correction are committed in the same
    // simulation tick. Playback projects the frame then all same-tick events;
    // the final boxscore must agree with the corrected public frame.
    boxscore.on_frame(&frame);
    let made = GameRecordEventV1 {
        tick: 20,
        event_seq: 1,
        quarter: 1,
        game_clock_ds: 7100,
        shot_clock_ds: 180,
        payload: GameRecordEventPayload::ShotResolved {
            shot_id: 1,
            shooter_roster_idx: 2,
            scorer_team: 0,
            points_awarded: 2,
            outcome_class: IntendedOutcomeClass::Swish as u8,
            rim_touched: 0,
            backboard_contact: 0,
            is_blocked: 0,
            blocker_roster_idx: ROSTER_IDX_NONE,
            is_goaltend: 0,
            assist_roster_idx: ROSTER_IDX_NONE,
            foul_on_shot: 0,
            telemetry: ShotTelemetryPublic {
                release_tick: 19,
                release_game_clock_ds: 7101,
                whistle_game_clock_ds: 0xFFFF,
                whistle_tick: 0xFFFF_FFFF,
                flight_resolved_tick: 20,
                basket_scored_tick: 20,
            },
        },
    };
    let correction = GameRecordEventV1 {
        tick: 20,
        event_seq: 2,
        quarter: 1,
        game_clock_ds: 7100,
        shot_clock_ds: 180,
        payload: GameRecordEventPayload::ScoringEventAmended {
            original_shot_event_seq: 1,
            shooter_roster_idx: 2,
            assist_roster_idx: ROSTER_IDX_NONE,
            team_side: CommandSide::Home as u8,
            amend_kind: 2,
            old_points: 2,
            new_points: 0,
            pts_delta: -2,
            fga_delta: -1,
            fgm_delta: -1,
            tpa_delta: 0,
            tpm_delta: 0,
            ast_delta: 0,
            blocker_roster_idx: ROSTER_IDX_NONE,
            blk_delta: 0,
        },
    };

    boxscore.apply_event(&made);
    boxscore.apply_event(&correction);
    assert_eq!(correction.tick, frame.tick);
    assert_eq!(boxscore.home.score_on_court, frame.score_home);
    assert_eq!(boxscore.home.score_official, frame.score_home);
    assert_eq!(boxscore.home.fgm, 0);
    assert_eq!(boxscore.home.fga, 0);
    assert_eq!(boxscore.players[2].pts, 0);
    assert_eq!(boxscore.players[2].fgm, 0);
}

#[test]
fn test_self_contained_hreplay_independent_of_disk_configs() {
    let root = repo_root();
    let bundle = ConfigBundle::load_from_dir(&root.join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "fiba",
            "bay_motion_split",
            "twin_towers_grit",
            31337,
            StateHashMode::PerTickRolling,
        )
        .unwrap();

    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    while !matches!(eng.state.cursor, EngineCursor::GameFinished) {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    let (final_sh, _, final_rh) = eng.last_hashes;
    let manifest = ReplayManifest {
        init_spec: spec,
        applied_commands: cmds,
        verification: Some(ReplayVerificationV1 {
            state_hash_checkpoints: vec![(0, sink.hashes[0].1)],
            final_tick: eng.state.sim_tick,
            final_state_hash: final_sh,
        }),
    };
    let container = HReplayContainer {
        manifest,
        hash_trace: None,
    };
    let mut bytes = container.to_bytes();
    assert!(bytes.len() <= 2_097_152);
    let mut bad_pad = bytes.clone();
    bad_pad[7] = 1;
    assert!(matches!(
        HReplayContainer::from_bytes(&bad_pad),
        Err(OutputError::Decode(DecodeError::NonZeroPadding {
            offset: 7,
            value: 1
        }))
    ));
    let decoded = HReplayContainer::from_bytes(&bytes).unwrap();
    // Replay completely offline without touching any config directory on disk!
    let outcome = decoded.replay_standalone().unwrap();
    assert_eq!(outcome.final_rolling_hash, final_rh);
    assert_eq!(outcome.final_state_hash, final_sh);
    let _ = &mut bytes;
}

#[test]
fn test_boxscore_scoring_amendment_and_28_pbp_zh() {
    let root = repo_root();
    let bundle = ConfigBundle::load_from_dir(&root.join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "twin_towers_grit",
            12,
            StateHashMode::Disabled,
        )
        .unwrap();
    let hdr = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let home_names: Vec<_> = spec
        .home_team
        .players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                i as u8,
                p.player_id.clone(),
                p.display_name.clone(),
                p.jersey_number_code,
            )
        })
        .collect();
    let away_names: Vec<_> = spec
        .away_team
        .players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                (15 + i) as u8,
                p.player_id.clone(),
                p.display_name.clone(),
                p.jersey_number_code,
            )
        })
        .collect();
    let mut boxs = LiveBoxScoreState::from_roster_names(
        spec.home_team.team_id.clone(),
        spec.away_team.team_id.clone(),
        &home_names,
        &away_names,
    );

    let ev_shot = GameRecordEventV1 {
        tick: 10,
        event_seq: 1,
        quarter: 1,
        game_clock_ds: 7100,
        shot_clock_ds: 180,
        payload: GameRecordEventPayload::ShotResolved {
            shot_id: 1,
            shooter_roster_idx: 2,
            scorer_team: 0,
            points_awarded: 3,
            outcome_class: IntendedOutcomeClass::Swish as u8,
            rim_touched: 0,
            backboard_contact: 0,
            is_blocked: 0,
            blocker_roster_idx: 0xFF,
            is_goaltend: 0,
            assist_roster_idx: 0,
            foul_on_shot: 0,
            telemetry: ShotTelemetryPublic {
                release_tick: 5,
                release_game_clock_ds: 7105,
                whistle_game_clock_ds: 0xFFFF,
                whistle_tick: 0xFFFF_FFFF,
                flight_resolved_tick: 10,
                basket_scored_tick: 10,
            },
        },
    };
    boxs.apply_event(&ev_shot);
    assert_eq!(boxs.home.score_on_court, 3);
    assert_eq!(boxs.players[2].tpm, 1);
    assert_eq!(boxs.players[2].tpa, 1);
    assert_eq!(boxs.players[0].ast, 1);

    // Missed 3PA tracked via ShotReleased -> ShotResolved pair
    let ev_rel3 = GameRecordEventV1 {
        tick: 11,
        event_seq: 2,
        quarter: 1,
        game_clock_ds: 7090,
        shot_clock_ds: 170,
        payload: GameRecordEventPayload::ShotReleased {
            shot_id: 2,
            shooter_roster_idx: 2,
            shot_value: 3,
            release_zone: 4,
            defender_slot: 5,
            nearest_def_dist_mm: 950,
            c_geom_centi: 42,
            release_x_mm: 6000,
            release_y_mm: 2500,
        },
    };
    let ev_miss3 = GameRecordEventV1 {
        tick: 11,
        event_seq: 3,
        quarter: 1,
        game_clock_ds: 7090,
        shot_clock_ds: 170,
        payload: GameRecordEventPayload::ShotResolved {
            shot_id: 2,
            shooter_roster_idx: 2,
            scorer_team: 0,
            points_awarded: 0,
            outcome_class: IntendedOutcomeClass::RimOut as u8,
            rim_touched: 1,
            backboard_contact: 0,
            is_blocked: 0,
            blocker_roster_idx: 0xFF,
            is_goaltend: 0,
            assist_roster_idx: 0xFF,
            foul_on_shot: 0,
            telemetry: ShotTelemetryPublic {
                release_tick: 10,
                release_game_clock_ds: 7100,
                whistle_game_clock_ds: 0xFFFF,
                whistle_tick: 0xFFFF_FFFF,
                flight_resolved_tick: 11,
                basket_scored_tick: 0xFFFF_FFFF,
            },
        },
    };
    boxs.apply_event(&ev_rel3);
    boxs.apply_event(&ev_miss3);
    assert_eq!(boxs.players[2].tpa, 2);
    assert_eq!(boxs.players[2].tpm, 1);

    // 0x19 downgrade 3 -> 2 pointer cleanly amends player + team boxscore
    let ev_amend = GameRecordEventV1 {
        // Review correction is emitted in the same simulation tick as the
        // original scoring event; consumers must apply 0x19 before projecting
        // the final boxscore for that frame.
        tick: ev_shot.tick,
        event_seq: 4,
        quarter: 1,
        game_clock_ds: 7100,
        shot_clock_ds: 180,
        payload: GameRecordEventPayload::ScoringEventAmended {
            original_shot_event_seq: 1,
            shooter_roster_idx: 2,
            assist_roster_idx: 0,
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
            blocker_roster_idx: 0xFF,
            blk_delta: 0,
        },
    };
    assert_eq!(ev_amend.tick, ev_shot.tick);
    boxs.apply_event(&ev_amend);
    assert_eq!(boxs.home.score_on_court, 2);
    assert_eq!(boxs.players[2].tpm, 0);
    assert_eq!(boxs.players[2].pts, 2);

    let line1 = render_event_zh(&hdr, &ev_shot);
    assert!(line1.contains("Q1"));
    assert!(line1.contains("命中 3 分球"));
    let line2 = render_event_zh(&hdr, &ev_amend);
    assert!(line2.contains("由 3 分改为 2 分"));
}

/// ARCH §10.5 archive chunks version 2: own-side coach sidecars ride along after the
/// frame/event payload; chunks without sidecars stay byte-identical to version 1.
#[test]
fn test_soa_zstd_v2_sidecar_chunks_round_trip_and_v1_stays_unchanged() {
    let root = repo_root();
    let bundle = ConfigBundle::load_from_dir(&root.join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            777,
            StateHashMode::PerTickRolling,
        )
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..700 {
        let _ = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
    }
    let hdr = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    assert_eq!(sink.self_coach_frames.len(), 2 * sink.public_frames.len());

    // Without sidecars the writer stays on version 1 (pre-P2.2 bytes, golden vector intact).
    let v1 = encode_soa_zstd_archive(&hdr, &sink.public_frames, &sink.events, 3).unwrap();
    let (_, seek_v1, _) = parse_seek_index(&v1).unwrap();
    for e in &seek_v1 {
        assert_eq!(
            u16::from_le_bytes([
                v1[e.file_offset as usize + 4],
                v1[e.file_offset as usize + 5]
            ]),
            LEGACY_CHUNK_VERSION
        );
    }
    assert!(decode_soa_zstd_archive(&v1).unwrap().sidecars.is_empty());

    // With sidecars every chunk is version 2 and round-trips both sides in tick order.
    let v2 = encode_soa_zstd_archive_with_coach_sidecars(
        &hdr,
        &sink.public_frames,
        &sink.events,
        &sink.self_coach_frames,
        3,
    )
    .unwrap();
    assert!(v2.len() > v1.len());
    let (_, seek_v2, _) = parse_seek_index(&v2).unwrap();
    assert_eq!(seek_v2.len(), seek_v1.len(), "same chunking");
    for e in &seek_v2 {
        let at = e.file_offset as usize;
        assert_eq!(&v2[at..at + 4], &CHUNK_MAGIC);
        assert_eq!(u16::from_le_bytes([v2[at + 4], v2[at + 5]]), CHUNK_VERSION);
    }
    let dec = decode_soa_zstd_archive(&v2).unwrap();
    assert_eq!(dec.frames, sink.public_frames);
    assert_eq!(dec.events, sink.events);
    // Chunks store home records before away ones, so compare per (tick, side).
    let mut got = dec.sidecars.clone();
    got.sort_by_key(|(side, sc)| (sc.tick, *side));
    let mut want = sink.self_coach_frames.clone();
    want.sort_by_key(|(side, sc)| (sc.tick, *side));
    assert_eq!(got, want);
    // Every sidecar decodes and its tick matches a frame of the same tick.
    for (side, sc) in dec.sidecars.iter().take(40) {
        assert!(dec.frames.iter().any(|f| f.tick == sc.tick));
        assert_eq!(sc.side, *side);
    }
    // Range decoding keeps only in-range sidecars (the first chunk holds ticks 0..=599).
    let part = decode_soa_zstd_archive_range(&v2, 650, 699).unwrap();
    assert!(part
        .sidecars
        .iter()
        .all(|(_, sc)| (650..=699).contains(&sc.tick)));
    assert!(part.sidecars.iter().any(|(_, sc)| sc.tick == 699));
    assert_eq!(
        part.sidecars.iter().filter(|(s, _)| *s == 0).count(),
        part.sidecars.iter().filter(|(s, _)| *s == 1).count()
    );

    // A first v1 chunk is not evidence that the archive has no sidecars.
    let mixed_sidecars: Vec<_> = sink
        .self_coach_frames
        .iter()
        .copied()
        .filter(|(_, sc)| sc.tick >= 600)
        .collect();
    let mixed = encode_soa_zstd_archive_with_coach_sidecars(
        &hdr,
        &sink.public_frames,
        &sink.events,
        &mixed_sidecars,
        3,
    )
    .unwrap();
    let (_, mixed_seek, footer) = parse_seek_index(&mixed).unwrap();
    assert_eq!(mixed_seek.len(), 2);
    for (entry, version) in mixed_seek.iter().zip([LEGACY_CHUNK_VERSION, CHUNK_VERSION]) {
        let offset = entry.file_offset as usize;
        assert_eq!(&mixed[offset + 4..offset + 6], &version.to_le_bytes());
    }
    let public = project_soa_archive(mixed.clone(), ArchiveSidecars::None).unwrap();
    assert_eq!(
        public, v1,
        "retain the exact public payload and relocate its seek footer"
    );
    for (policy, side) in [(ArchiveSidecars::Home, 0), (ArchiveSidecars::Away, 1)] {
        let projected = project_soa_archive(mixed.clone(), policy).unwrap();
        let dec = decode_soa_zstd_archive(&projected).unwrap();
        assert_eq!(dec.header, hdr);
        assert_eq!(dec.frames, sink.public_frames);
        assert_eq!(dec.events, sink.events);
        assert_eq!(
            dec.sidecars,
            mixed_sidecars
                .iter()
                .copied()
                .filter(|(s, _)| *s == side)
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(
        project_soa_archive(mixed.clone(), ArchiveSidecars::All).unwrap(),
        mixed
    );
    // Invalid seek count, extent, range or payload must not return an unfiltered file.
    for (offset, value) in [
        (footer + 4, 255),
        (footer + 8, 1),
        (footer + 8 + 22, 0),
        (mixed_seek[1].file_offset as usize + 24, 0),
    ] {
        let mut broken = mixed.clone();
        assert_ne!(broken[offset], value);
        broken[offset] = value;
        assert!(
            project_soa_archive(broken, ArchiveSidecars::None).is_err(),
            "accepted corruption at {offset}"
        );
    }

    // A truncated sidecar payload is rejected rather than silently dropped.
    let mut cut = v2.clone();
    cut.truncate(v2.len() - 40);
    assert!(decode_soa_zstd_archive(&cut).is_err());

    // Golden fixture for the JS codec: the first 10 ticks with their sidecars.
    let fixtures_dir = root.join("crates/hoops-output/tests/fixtures");
    fs::create_dir_all(&fixtures_dir).unwrap();
    let head = sink.public_frames[..10].to_vec();
    let head_events: Vec<GameRecordEventV1> = sink
        .events
        .iter()
        .filter(|e| e.tick <= head[9].tick)
        .cloned()
        .collect();
    let head_sc: Vec<(u8, SelfCoachFrameSidecar)> = sink
        .self_coach_frames
        .iter()
        .filter(|(_, sc)| sc.tick <= head[9].tick)
        .cloned()
        .collect();
    let golden =
        encode_soa_zstd_archive_with_coach_sidecars(&hdr, &head, &head_events, &head_sc, 3)
            .unwrap();
    let golden_dec = decode_soa_zstd_archive(&golden).unwrap();
    assert_eq!(golden_dec.sidecars.len(), head_sc.len());
    let golden_json = serde_json::to_string_pretty(&serde_json::json!({
        "chunk_version": CHUNK_VERSION,
        "frame_count": head.len(),
        "event_count": head_events.len(),
        "sidecar_count": head_sc.len(),
        "sidecar_bytes": SELF_COACH_SIDECAR_BYTES,
        "sidecars": golden_dec.sidecars.iter().map(|(s, sc)| serde_json::json!({
            "side": s,
            "tick": sc.tick,
            "handler_slot": sc.handler_slot,
            "decision_action": sc.decision_action,
            "handler_epv_centi": sc.handler_epv_centi,
            "pass1_slot": sc.pass1_slot,
            "pass1_intercept_permille": sc.pass1_intercept_permille,
        })).collect::<Vec<_>>(),
    }))
    .unwrap();
    if std::env::var("HOOPS_UPDATE_OUTPUT_GOLDEN").as_deref() == Ok("1") {
        // Explicit maintenance path only; default test runs verify existing golden fixtures.
        fs::create_dir_all(&fixtures_dir).unwrap();
        fs::write(
            fixtures_dir.join("archive_soa_zstd_v2_golden.hframes.zst"),
            &golden,
        )
        .unwrap();
        fs::write(
            fixtures_dir.join("archive_soa_zstd_v2_golden.json"),
            &golden_json,
        )
        .unwrap();
    } else {
        let existing_v2 =
            fs::read(fixtures_dir.join("archive_soa_zstd_v2_golden.hframes.zst")).unwrap();
        if existing_v2 != golden {
            let dec_existing = decode_soa_zstd_archive(&existing_v2).unwrap();
            assert_eq!(dec_existing.header, golden_dec.header);
            assert_eq!(dec_existing.frames, golden_dec.frames);
            assert_eq!(dec_existing.events, golden_dec.events);
            assert_eq!(dec_existing.sidecars, golden_dec.sidecars);
        }
        assert_eq!(
            fs::read_to_string(fixtures_dir.join("archive_soa_zstd_v2_golden.json")).unwrap(),
            golden_json
        );
    }
}

#[test]
fn test_pbp_zh_non_steal_rule_none_turnover_renders_pass_turnover_text() {
    let root = repo_root();
    let bundle = ConfigBundle::load_from_dir(&root.join("configs")).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let hdr = Hps1Header::from_init_spec(&spec, StreamVisibility::PublicOnly);
    let ev = GameRecordEventV1 {
        tick: 42,
        event_seq: 1,
        quarter: 1,
        game_clock_ds: 7150,
        shot_clock_ds: 200,
        payload: GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: 0,
            team_side: 0,
            turnover_rule_code: RuleCode::NONE as u16,
            stealer_roster_idx: ROSTER_IDX_NONE,
            is_live_steal: 0,
        },
    };
    let text = render_event_zh(&hdr, &ev);
    assert!(text.contains("传球/丢球失误"), "got: {text}");
    assert!(!text.contains("无犯规/违例"), "got: {text}");
}
