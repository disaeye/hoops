use std::path::PathBuf;

use hoops_config::*;
use hoops_core::*;

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

#[test]
fn offball_screen_rules_cover_all_coverages_and_reject_deep_predicates() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let coverage_of = |id: &str| {
        bundle
            .defenses
            .iter()
            .find(|plan| plan.gameplan_id.as_str() == id)
            .unwrap()
            .offball_screen_rules[0]
            .coverage
    };
    assert_eq!(coverage_of("drop_base"), OffBallScreenCoverage::ChaseOver);
    assert_eq!(
        coverage_of("mile_high_drop"),
        OffBallScreenCoverage::ChaseOver
    );
    assert_eq!(coverage_of("switch_all"), OffBallScreenCoverage::Switch);
    assert_eq!(coverage_of("blitz_heavy"), OffBallScreenCoverage::TopLock);
    assert_eq!(coverage_of("zone_2_3"), OffBallScreenCoverage::GoUnder);

    let mut raw: hoops_config::loader::RawDefenseFile =
        toml::from_str(include_str!("../../../configs/defenses/drop_base.toml")).unwrap();
    raw.offball_screen_rules[0].style = Some(OffBallScreenStyle::PinDown);
    raw.offball_screen_rules[0].predicates = vec![hoops_config::loader::RawPredicateExpr::Cmp {
        subject: 4,
        metric_key: RawMetricKey::Name("shot_clock_ds".to_owned()),
        op: 0,
        val: 80.0,
    }];
    let compiled = compile_defense(raw).unwrap();
    assert_eq!(
        compiled.offball_screen_rules[0].style,
        Some(OffBallScreenStyle::PinDown)
    );
    assert_eq!(compiled.offball_screen_rules[0].predicates.len(), 1);
    let decoded =
        CompiledDefenseGameplan::from_canonical_le_bytes(&compiled.to_canonical_le_bytes())
            .unwrap();
    assert_eq!(decoded, compiled);

    let mut raw: hoops_config::loader::RawDefenseFile =
        toml::from_str(include_str!("../../../configs/defenses/drop_base.toml")).unwrap();
    raw.offball_screen_rules[0].predicates = vec![hoops_config::loader::RawPredicateExpr::Not {
        inner: Box::new(hoops_config::loader::RawPredicateExpr::Not {
            inner: Box::new(hoops_config::loader::RawPredicateExpr::Not {
                inner: Box::new(hoops_config::loader::RawPredicateExpr::Not {
                    inner: Box::new(hoops_config::loader::RawPredicateExpr::Not {
                        inner: Box::new(hoops_config::loader::RawPredicateExpr::Cmp {
                            subject: 4,
                            metric_key: RawMetricKey::Name("shot_clock_ds".to_owned()),
                            op: 0,
                            val: 80.0,
                        }),
                    }),
                }),
            }),
        }),
    }];
    assert!(compile_defense(raw).is_err());
}

#[test]
fn test_load_all_workspace_configs_and_deterministic_hashes() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    assert_eq!(bundle.nba_ruleset.rule_id, "nba_2023_24");
    assert_eq!(bundle.fiba_ruleset.rule_id, "fiba_2024");
    assert_eq!(bundle.defenses.len(), 5);
    assert_eq!(bundle.teams.len(), 4);
    assert_eq!(bundle.badges.len(), 8);
    assert_eq!(bundle.tactical_catalog().spacings.len(), 6);
    assert_eq!(bundle.tactical_catalog().actions.len(), 12);
    assert_eq!(bundle.tactical_catalog().read_rule_sets.len(), 4);
    assert_eq!(bundle.tactical_catalog().team_gameplans.len(), 4);

    let spec1 = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let spec2 = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    assert_eq!(spec1.config_hashes, spec2.config_hashes);
    assert!(spec1.tactical_catalog.is_some());
    assert!(spec1.to_canonical_le_bytes().len() <= MAX_INIT_SPEC_BYTES);
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new(&spec1, &mut sink).unwrap();
    let regular = engine
        .tactical_context(0, GameSituation::RegularHalfcourt)
        .expect("home tactical context");
    let clutch = engine
        .tactical_context(1, GameSituation::Clutch)
        .expect("away clutch tactical context");
    assert_eq!(regular.spacing_id, clutch.spacing_id);
    assert_eq!(regular.action_id, clutch.action_id);
    assert_eq!(regular.read_rule_set_id, clutch.read_rule_set_id);

    let mut eng = engine;

    let mut cmds = Vec::new();
    for _ in 0..50 {
        let _ = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

#[test]
fn team_file_rejects_missing_gameplan_and_legacy_defense_key() {
    use hoops_config::loader::RawTeamFile;

    let team_toml = include_str!("../../../configs/teams/boston_five_out.toml");
    let (header, rest) = team_toml.split_once("[gameplan]").unwrap();
    let (_, tactics) = rest.split_once("[tactics]").unwrap();
    let undeclared = format!("{header}[tactics]{tactics}");
    let error = toml::from_str::<RawTeamFile>(&undeclared).unwrap_err();
    assert!(error.message().contains("missing field `gameplan`"));

    let duplicated = team_toml.replace(
        "[tactics]",
        "[tactics]\ndefensive_gameplan_id = \"switch_all\"",
    );
    let error = toml::from_str::<RawTeamFile>(&duplicated).unwrap_err();
    assert!(error
        .message()
        .contains("unknown field `defensive_gameplan_id`"));
}

#[test]
fn declared_gameplans_follow_team_identity_when_home_and_away_swap() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let build = |home, away| {
        bundle
            .build_production_match_init_spec("nba", home, away, 42, StateHashMode::Disabled)
            .unwrap()
    };
    let forward = build("boston_five_out", "mile_high_hub");
    let reverse = build("mile_high_hub", "boston_five_out");
    let plans = &forward.tactical_catalog.as_ref().unwrap().team_gameplans;
    let reversed = &reverse.tactical_catalog.as_ref().unwrap().team_gameplans;
    assert_eq!(plans.len(), 2);
    assert_eq!(reversed.len(), 2);
    for (side, plan) in plans.iter().enumerate() {
        assert_eq!(usize::from(plan.team_id), side);
        let mut expected = plan.clone();
        expected.team_id = (1 - side) as u16;
        assert_eq!(reversed[1 - side], expected);
        assert_eq!(plan.role_defs.len(), 6);
        assert_eq!(plan.situational_profiles.len(), 8);
        assert_eq!(plan.rotation_script.stints.len(), 3);
        assert!(
            plan.situational_profiles
                .iter()
                .any(|profile| profile.matchup_hunt.is_some())
                == (side == 1)
        );
        let defense_id = if side == 0 {
            "switch_all"
        } else {
            "mile_high_drop"
        };
        assert_eq!(
            forward.defenses[usize::from(plan.defense_gameplan_id)]
                .gameplan_id
                .as_str(),
            defense_id
        );
        assert_eq!(
            plan.situational_profiles[0]
                .tempo_profile
                .crash_offensive_rebounders,
            (side + 1) as u8
        );
    }
    assert_ne!(
        forward.config_hashes.playbooks_sha256,
        reverse.config_hashes.playbooks_sha256
    );
    assert_eq!(
        MatchInitSpecV2::from_canonical_le_bytes(&reverse.to_canonical_le_bytes()).unwrap(),
        reverse
    );
}

#[test]
fn team_tactics_reject_removed_play_weights() {
    use hoops_config::loader::RawTeamFile;

    let input = include_str!("../../../configs/teams/boston_five_out.toml")
        .replace("[tactics]", "[tactics]\nplay_weights = []");
    let error = toml::from_str::<RawTeamFile>(&input).expect_err("legacy key must fail");
    assert!(error.message().contains("unknown field `play_weights`"));
}

#[test]
fn defense_overrides_and_invalid_catalog_are_rejected() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let spec = bundle
        .build_production_match_init_spec(
            "nba",
            "twin_towers_grit",
            "bay_motion_split",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let plan = &spec.tactical_catalog.as_ref().unwrap().team_gameplans[0];
    assert_eq!(plan.defense_situational_overrides.len(), 1);
    assert_eq!(
        plan.defense_situational_overrides[0].situation,
        GameSituation::Clutch
    );
    assert_eq!(
        spec.defenses[usize::from(plan.defense_situational_overrides[0].defense_gameplan_id)]
            .gameplan_id
            .as_str(),
        "zone_2_3"
    );
    assert_eq!(
        MatchInitSpecV2::from_canonical_le_bytes(&spec.to_canonical_le_bytes()).unwrap(),
        spec
    );

    let mut invalid = spec.clone();
    invalid.tactical_catalog.as_mut().unwrap().actions[0].step_count = 0;
    assert!(matches!(
        MatchInitSpecV2::from_canonical_le_bytes(&invalid.to_canonical_le_bytes()),
        Err(DecodeError::InvalidFieldValue { .. })
    ));
    assert!(matches!(
        SimulationEngine::new(&invalid, &mut NullSimSink),
        Err(EngineInitError::InvalidTacticalCatalog)
    ));
}

#[test]
fn unified_defense_gameplan_round_trips_and_stays_team_specific() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let build = |home, away| {
        bundle
            .build_production_match_init_spec("nba", home, away, 42, StateHashMode::Disabled)
            .unwrap()
    };
    let inspect = |spec: &MatchInitSpecV2, id: GameplanId| {
        spec.defenses
            .iter()
            .find(|plan| plan.gameplan_id == id)
            .unwrap()
            .clone()
    };
    let spec = build("bay_motion_split", "mile_high_hub");
    let bytes = spec.to_canonical_le_bytes();
    let decoded = MatchInitSpecV2::from_canonical_le_bytes(&bytes).unwrap();
    assert_eq!(decoded, spec);
    let baseline = inspect(&decoded, decoded.team_defense_gameplan_id(0));
    let customized = inspect(&decoded, decoded.team_defense_gameplan_id(1));
    assert!(!baseline.offball_screen_rules.is_empty());
    assert_eq!(
        baseline.offball_screen_rules[0].coverage,
        OffBallScreenCoverage::ChaseOver
    );
    assert_eq!(
        customized.offball_screen_rules[0].coverage,
        OffBallScreenCoverage::ChaseOver
    );
    assert!(baseline
        .pnr_rules
        .iter()
        .any(|r| r.rule_id.as_str() == "ice_side_drop"));
    assert!(baseline.lineup_constraints.is_none());
    assert!(baseline.opponent_adjustments.is_empty());
    assert_eq!(customized.domino_rotation, [1, 2, 3, 4, 0]);
    assert_eq!(
        customized.lineup_constraints.unwrap().min_primary_creators,
        1
    );
    assert_eq!(customized.closing_lineup_ranks, Some([0, 1, 2, 3, 4]));
    assert_eq!(customized.stagger_groups, vec![[0, 4], [2, 3]]);
    assert!(customized.sideline_trap_enabled);
    assert_eq!(customized.possession_platoons, vec![[1, 6]]);
    assert_eq!(customized.opponent_adjustments.len(), 4);
    assert!(customized.opponent_adjustments.iter().any(|adjustment| {
        adjustment.adjustment == OpponentAdjustmentV2::DoubleOnCatch && adjustment.target == Some(0)
    }));
    assert!(customized
        .opponent_adjustments
        .iter()
        .any(|adjustment| { adjustment.adjustment == OpponentAdjustmentV2::HackTarget }));
    let reverse = build("mile_high_hub", "bay_motion_split");
    assert_eq!(
        inspect(&reverse, reverse.team_defense_gameplan_id(0)),
        customized
    );

    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&decoded, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..50 {
        step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

#[test]
fn attribute_keys_follow_wire_order() {
    use hoops_core::tactics::eval_slot_metric;

    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "mile_high_hub",
            "twin_towers_grit",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let hub = &spec.home_team.players[4];
    let mut probe = hub.clone();
    for (i, attr) in AttrIdx::ALL.into_iter().enumerate() {
        probe.attributes[attr] = i as u8;
        assert_eq!(attr as usize, i);
        assert_eq!(metric_key_from_name(attr.name()), Some(7 + i as u16));
        assert_eq!(AttrIdx::from_metric_key(attr.metric_key()), Some(attr));
        assert_eq!(eval_slot_metric(&probe, attr.metric_key()), i as f64);
    }
    assert_eq!(
        probe.attributes.to_canonical_le_bytes(),
        (0_u8..38).collect::<Vec<_>>()
    );
    assert_eq!(eval_slot_metric(hub, 1), hub.physical.wingspan_cm);
}

#[test]
fn slot_metric_keys_use_single_wire_namespace() {
    use hoops_core::tactics::eval_slot_metric;

    assert_eq!(AttrIdx::FIRST_METRIC_KEY, 7);
    assert_eq!(AttrIdx::LAST_METRIC_KEY, 44);
    for (index, attr) in AttrIdx::ALL.into_iter().enumerate() {
        let key = 7 + index as u16;
        assert_eq!(attr.metric_key(), key);
        assert_eq!(resolve_metric_key(&RawMetricKey::Id(key)).unwrap(), key);
        assert_eq!(
            resolve_metric_key(&RawMetricKey::Name(attr.name().to_owned())).unwrap(),
            key
        );
    }
    assert_eq!(metric_key_from_name("height_cm"), Some(0));
    assert_eq!(metric_key_from_name("wingspan_cm"), Some(1));
    assert_eq!(metric_key_from_name("standing_reach_cm"), Some(2));
    assert_eq!(metric_key_from_name("not_a_metric"), None);
    for (name, metric) in [
        (
            "observed_pnr_coverage",
            OffensiveContextMetric::ObservedPnrCoverage,
        ),
        (
            "defender_gap_to_shooter_m",
            OffensiveContextMetric::DefenderGapToShooterM,
        ),
        (
            "handler_double_teamed",
            OffensiveContextMetric::HandlerDoubleTeamed,
        ),
        (
            "matchup_speed_diff",
            OffensiveContextMetric::MatchupSpeedDiff,
        ),
        ("defense_is_zone", OffensiveContextMetric::DefenseIsZone),
        (
            "defense_is_pressing",
            OffensiveContextMetric::DefenseIsPressing,
        ),
        (
            "paint_defender_count",
            OffensiveContextMetric::PaintDefenderCount,
        ),
    ] {
        assert_eq!(metric_key_from_name(name), Some(metric as u16));
        assert_eq!(
            resolve_metric_key(&RawMetricKey::Id(metric as u16)).ok(),
            Some(metric as u16)
        );
    }
    assert!(resolve_metric_key(&RawMetricKey::Id(OffensiveContextMetric::LAST_KEY + 1)).is_err());

    let mut player = ConfigBundle::load_from_dir(&configs_dir())
        .unwrap()
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            7,
            StateHashMode::Disabled,
        )
        .unwrap()
        .home_team
        .players[0]
        .clone();
    player.physical.height_cm = 180.0;
    player.physical.wingspan_cm = 175.0;
    player.physical.standing_reach_cm = 235.0;
    player.physical.weight_kg = 78.0;
    player.physical.age = 18;
    assert_eq!(eval_slot_metric(&player, 0), 180.0);
}

#[derive(Default)]
struct FullGameChecks {
    frame_minutes_ds: [u32; 2],
    clock_adjustments_ds: [i32; 2],
    final_minutes_ds: Option<[u32; 2]>,
    disqualified: [bool; 30],
    forced_substitutions: u32,
    defensive_three_seconds: [u32; 2],
}

impl SimSink for FullGameChecks {
    fn on_debug_frame(&mut self, _: &DebugOverlayFrameV1) {}
    fn on_audit(&mut self, _: &AuditGroundTruthRecord) {}
    fn on_anchored_command(&mut self, _: &AnchoredCommand) {}
    fn on_tick_hashes(&mut self, _: u32, _: [u8; 32], _: [u8; 32], _: [u8; 32]) {}

    fn on_public_frame(&mut self, frame: &PublicFrameV1) {
        if frame.ball_flags & 0x20 != 0 {
            for player in &frame.players {
                let r = usize::from(player.roster_idx);
                if r < 30 {
                    self.frame_minutes_ds[r / 15] += 1;
                }
            }
        }
    }

    fn on_game_event(&mut self, event: &GameRecordEventV1) {
        match &event.payload {
            GameRecordEventPayload::ClockAdjusted {
                delta_game_clock_ds_signed,
                affected_slot_mask,
                affected_roster_indices,
                ..
            } => {
                for (slot, &r) in affected_roster_indices.iter().enumerate() {
                    if affected_slot_mask & (1 << slot) != 0 {
                        self.clock_adjustments_ds[usize::from(r) / 15] -=
                            i32::from(*delta_game_clock_ds_signed);
                    }
                }
            }
            GameRecordEventPayload::FoulAssessedRecord {
                offender_roster_idx,
                ejected_or_fouled_out_flags,
                ..
            } if ejected_or_fouled_out_flags & 1 != 0 => {
                let r = usize::from(*offender_roster_idx);
                assert!(
                    !self.disqualified[r],
                    "disqualified player {r} fouled again at tick {}",
                    event.tick
                );
                self.disqualified[r] = true;
            }
            GameRecordEventPayload::SubstitutionApplied {
                out_roster_idx,
                sub_priority_tier: 0,
                ..
            } if self.disqualified[usize::from(*out_roster_idx)] => {
                self.forced_substitutions += 1;
            }
            GameRecordEventPayload::ViolationTriggered {
                rule_code,
                team_side,
                ..
            } if *rule_code == RuleCode::VIO_DEF_3S as u16 => {
                self.defensive_three_seconds[usize::from(*team_side)] += 1;
            }
            GameRecordEventPayload::GameEnded {
                final_court_time_ds,
                ..
            } => {
                self.final_minutes_ds = Some([
                    final_court_time_ds.0[..15].iter().sum(),
                    final_court_time_ds.0[15..].iter().sum(),
                ]);
            }
            _ => {}
        }
    }
}

#[test]
fn full_games_count_minutes_once_and_replace_disqualified_players() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let cases = [
        ("nba", 42_u64),
        ("fiba", 1),
        ("fiba", 2),
        ("fiba", 3),
        ("fiba", 4),
        ("fiba", 5),
        ("fiba", 6),
        ("fiba", 7),
        ("fiba", 8),
        ("fiba", 9),
        ("fiba", 10),
        ("fiba", 11),
        ("fiba", 12),
    ];
    // Only immutable configuration is shared; every game retains its own spec,
    // engine and observer. Join every worker even when an assertion panics.
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    let forced_substitutions = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                let bundle = &bundle;
                let cases = &cases;
                scope.spawn(move || {
                    cases
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| i % workers == worker)
                        .map(|(_, &(rule, seed))| check_full_game(bundle, rule, seed))
                        .sum::<u32>()
                })
            })
            .collect();
        let mut forced = 0u32;
        let mut first_panic = None;
        for handle in handles {
            match handle.join() {
                Ok(count) => forced += count,
                Err(error) if first_panic.is_none() => first_panic = Some(error),
                Err(_) => {}
            }
        }
        if let Some(error) = first_panic {
            std::panic::resume_unwind(error);
        }
        forced
    });
    assert!(forced_substitutions > 0);
}

fn check_full_game(bundle: &ConfigBundle, rule: &str, seed: u64) -> u32 {
    let spec = bundle
        .build_match_init_spec(
            rule,
            "boston_five_out",
            "twin_towers_grit",
            seed,
            StateHashMode::Disabled,
        )
        .unwrap();
    let mut sink = FullGameChecks::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands = Vec::new();
    let end = loop {
        commands.clear();
        let step = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if !matches!(step, StepStatus::TickCompleted { .. }) {
            break step;
        }
    };
    assert!(
        matches!(end, StepStatus::Finished { .. }),
        "{rule}: {end:?}"
    );
    assert_eq!(
        engine.state.end_reason,
        Some(GameEndReason::Normal),
        "{rule}"
    );
    let period_ds = u32::from(spec.ruleset.clocks.quarter_sec) * 40;
    let ot_ds = u32::from(engine.state.quarter.saturating_sub(4))
        * u32::from(spec.ruleset.clocks.ot_sec)
        * 10;
    let expected = (period_ds + ot_ds) * 5;
    assert_eq!(sink.final_minutes_ds, Some([expected; 2]), "{rule}");
    for team in 0..2 {
        assert_eq!(
            sink.frame_minutes_ds[team].saturating_add_signed(sink.clock_adjustments_ds[team]),
            expected,
            "{rule} team {team}"
        );
    }
    sink.forced_substitutions
}

/// Overtime is a real period: a regulation tie at the buzzer must lead to an
/// OT period that completes normally, and the court-minute accounting must
/// follow it (240/200 regulation minutes plus 25 per OT, five players each).
#[test]
fn tied_regulation_goes_to_overtime_and_minutes_follow() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let mut overtime_verified = 0_u32;
    for (rule, seed) in [("nba", 42_u64), ("fiba", 7_u64)] {
        let spec = bundle
            .build_match_init_spec(
                rule,
                "boston_five_out",
                "twin_towers_grit",
                seed,
                StateHashMode::Disabled,
            )
            .unwrap();
        let mut sink = FullGameChecks::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let mut commands = Vec::new();
        let mut ot_ticks = 0_u32;
        let mut staged_tie = false;
        let mut buzzer_beater_in_flight = false;
        let end = loop {
            commands.clear();
            if engine.state.quarter == 4
                && engine.state.game_clock_running
                && engine.state.game_clock_rem_10us <= SUB_DS_UNITS
            {
                // Force the tie on the very tick the clock expires, whatever live phase
                // it runs in (live ball, shot in flight, scramble). The engine expires
                // the game clock *before* any new scoring in that tick, so only a shot
                // already in the air could still break the tie: a legitimate buzzer-beater
                // released before the horn still counts, so the forced tie cannot hold
                // and that matchup legitimately ends without overtime.
                let tied = engine.state.team_states[0].score_on_court;
                engine.state.team_states[1].score_on_court = tied;
                assert!(engine
                    .state
                    .team_states
                    .iter()
                    .all(|ts| ts.score_official_override.is_none()));
                staged_tie = true;
                buzzer_beater_in_flight = engine.state.ball.ball_state == BallState::ShotFlight;
            } else if engine.state.quarter > 4 {
                ot_ticks += 1;
            }
            let step = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            if !matches!(step, StepStatus::TickCompleted { .. }) {
                break step;
            }
        };
        assert!(
            matches!(end, StepStatus::Finished { .. }),
            "{rule}: {end:?}"
        );
        assert_eq!(
            engine.state.end_reason,
            Some(GameEndReason::Normal),
            "{rule}"
        );
        assert!(
            staged_tie,
            "{rule}: fixture needs an ordinary live-ball regulation horn"
        );
        let ot_periods = usize::from(engine.state.quarter.saturating_sub(4));
        let period_ds = u32::from(spec.ruleset.clocks.quarter_sec) * 40;
        if buzzer_beater_in_flight && ot_periods == 0 {
            // The tie was staged while a shot released before the horn was still in the
            // air; if that shot was made, the basket counts and ends the game without OT.
            // If the in-flight shot missed, the tie holds and overtime legitimately follows.
            assert_ne!(
                engine.state.team_states[0].score_on_court,
                engine.state.team_states[1].score_on_court,
                "{rule}: the buzzer-beater must decide the game"
            );
            let expected = period_ds * 5;
            assert_eq!(
                sink.final_minutes_ds,
                Some([expected; 2]),
                "{rule}: regulation-only minutes"
            );
            continue;
        }
        assert!(
            ot_periods >= 1,
            "{rule}: the forced tie must produce overtime"
        );
        overtime_verified += 1;
        println!("{rule} seed={seed}: {ot_periods} OT period(s), {ot_ticks} OT ticks, minutes per team = {} ds", (u32::from(spec.ruleset.clocks.quarter_sec) * 40 + ot_periods as u32 * u32::from(spec.ruleset.clocks.ot_sec) * 10) * 5);
        assert!(ot_ticks > 0, "{rule}: overtime must actually be played");
        let ot_ds = ot_periods as u32 * u32::from(spec.ruleset.clocks.ot_sec) * 10;
        let expected = (period_ds + ot_ds) * 5;
        assert_eq!(
            sink.final_minutes_ds,
            Some([expected; 2]),
            "{rule}: {ot_periods} OT period(s), minutes must follow them"
        );
        for team in 0..2 {
            assert_eq!(
                sink.frame_minutes_ds[team].saturating_add_signed(sink.clock_adjustments_ds[team]),
                expected,
                "{rule} team {team}"
            );
        }
    }
    assert!(
        overtime_verified >= 1,
        "at least one matchup must actually reach and play overtime"
    );
}

#[test]
fn nba_zone_defense_clears_the_lane() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let mut spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "twin_towers_grit",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let zone_idx = spec
        .defenses
        .iter()
        .position(|plan| plan.gameplan_id.as_str() == "zone_2_3")
        .unwrap() as u16;
    spec.tactical_catalog.as_mut().unwrap().team_gameplans[1].defense_gameplan_id = zone_idx;
    let mut sink = FullGameChecks::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands = Vec::new();
    loop {
        commands.clear();
        match step_with_batch_ai(&mut engine, &mut sink, &mut commands) {
            StepStatus::TickCompleted { .. } => {}
            StepStatus::Finished { .. } => break,
            status => panic!("unexpected game status: {status:?}"),
        }
    }
    assert_eq!(engine.state.end_reason, Some(GameEndReason::Normal));
    println!("defensive_three_seconds={:?}", sink.defensive_three_seconds);
    assert!(
        sink.defensive_three_seconds[1] <= 10,
        "{} away defensive three-second violations",
        sink.defensive_three_seconds[1]
    );
}

#[test]
fn validate_tunables_rejects_unsafe_physics_parameters() {
    let defaults = EngineTunables::default();
    assert!(hoops_config::compiler::validate_tunables(&defaults).is_ok());

    // Legacy V1 records are accepted with their documented safe fallback arrays.
    let mut legacy = defaults.clone();
    legacy.tunables_schema_version = 1;
    assert!(hoops_config::compiler::validate_tunables(&legacy).is_ok());

    let mut bad = defaults.clone();
    bad.physics.ball_ground_params[0] = 1.01;
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults.clone();
    bad.physics.ball_ground_params[1] = f64::NAN;
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults.clone();
    bad.physics.contact_params[0] = 2.5; // Contact recovery is an integral tick count.
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults.clone();
    bad.physics.contact_params[3] = 1.01; // Anchor inverse-mass ratio must remain normalized.
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults.clone();
    bad.physics.locomotion_params[5] = 1.01; // Recovery turn penalty is a ratio.
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults.clone();
    bad.physics.shot_windup_params[0] = 2.5; // Wind-up must not silently truncate fractional ticks.
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());

    let mut bad = defaults;
    bad.physics.shot_windup_params[3] = f64::INFINITY;
    assert!(hoops_config::compiler::validate_tunables(&bad).is_err());
}

#[test]
fn test_config_rejects_invalid_runoff_and_deep_predicate() {
    let mut bad_rules = RuleSet::nba_default();
    bad_rules.court.oob_runoff_m = 1.5; // < 2.0 min!
    assert!(validate_ruleset(&bad_rules).is_err());
    bad_rules.court.oob_runoff_m = 6.5; // > 6.0 max!
    assert!(validate_ruleset(&bad_rules).is_err());

    let deep_def_toml = r#"
gameplan_id = "too_deep"
base_scheme = 0
switch_max_height_diff_cm = 12.0
help_shrink_level = 50
hide_on_weakest_shooter = false
pre_switch_enabled = false
pre_switch_trigger_radius_m = 1.5
scram_switch_enabled = false
peel_switch_enabled = false

[[pnr_rules]]
rule_id = "depth_5_rule"
coverage = "Drop"
on_ball_action = 0
help_rule = 0

[[pnr_rules.predicates]]
kind = "Not"
[pnr_rules.predicates.inner]
kind = "Not"
[pnr_rules.predicates.inner.inner]
kind = "Not"
[pnr_rules.predicates.inner.inner.inner]
kind = "Not"
[pnr_rules.predicates.inner.inner.inner.inner]
kind = "Cmp"
subject = 1
metric_key = 7
op = 0
val = 70.0
"#;
    let raw: hoops_config::loader::RawDefenseFile = toml::from_str(deep_def_toml).unwrap();
    assert!(compile_defense(raw).is_err());
}

#[test]
fn build_production_match_init_spec_always_populates_default_shot_kinematics() {
    let mut bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    bundle.shot_kinematics = None;

    let legacy_spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    assert!(
        legacy_spec.shot_kinematics.is_none(),
        "legacy build_match_init_spec must preserve None for wire-compat tests"
    );

    let prod_spec = bundle
        .build_production_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    assert_eq!(
        prod_spec.shot_kinematics,
        Some(ShotKinematicsConfigV1::default()),
        "production spec must populate default ShotKinematicsConfigV1 when shot_kinematics.json is absent"
    );
    assert_ne!(
        legacy_spec.config_hashes.tunables_sha256, prod_spec.config_hashes.tunables_sha256,
        "production spec tunables hash must include the populated shot_kinematics extension"
    );
    assert!(prod_spec.to_canonical_le_bytes().len() <= MAX_INIT_SPEC_BYTES);

    // Backfilling a legacy spec via ensure_production_shot_kinematics must match prod_spec hashes.
    let mut backfilled = legacy_spec;
    ensure_production_shot_kinematics(&mut backfilled).unwrap();
    assert_eq!(backfilled.shot_kinematics, prod_spec.shot_kinematics);
    assert_eq!(backfilled.config_hashes, prod_spec.config_hashes);
}
