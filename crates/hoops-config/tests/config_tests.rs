use std::path::PathBuf;

use hoops_config::*;
use hoops_core::*;

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

fn copy_config_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_config_tree(&source, &target);
        } else {
            std::fs::copy(source, target).unwrap();
        }
    }
}

#[test]
fn shot_kinematics_json_loads_validates_and_injects_without_component_hash_changes() {
    let base = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    assert!(base.shot_kinematics.is_none());
    let root = std::env::temp_dir().join(format!("hoops-skc1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    copy_config_tree(&configs_dir(), &root);
    std::fs::write(
        root.join("shot_kinematics.json"),
        r#"{
        "ground_prep_brake_accel_m_s2": 4.0,
        "ground_prep_turn_rate_rad_s": 6.0,
        "speed_free_threshold_m_s": 1.0,
        "speed_penalty_span_m_s": 3.0,
        "facing_free_threshold_rad": 0.2,
        "facing_penalty_span_rad": 1.0,
        "max_imbalance_logit_penalty": 1.5
    }"#,
    )
    .unwrap();
    let configured = ConfigBundle::load_from_dir(&root).unwrap();
    let spec = configured
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::PerTickRolling,
        )
        .unwrap();
    assert!(spec.shot_kinematics.is_some());
    assert_eq!(
        spec.config_hashes,
        base.build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::PerTickRolling,
        )
        .unwrap()
        .config_hashes
    );
    let mut sink = NullSimSink;
    let engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    assert_eq!(engine.shot_kinematics(), spec.shot_kinematics.as_ref());

    std::fs::write(
        root.join("shot_kinematics.json"),
        r#"{
        "ground_prep_brake_accel_m_s2": 0.1,
        "ground_prep_turn_rate_rad_s": 6.0,
        "speed_free_threshold_m_s": 1.0,
        "speed_penalty_span_m_s": 3.0,
        "facing_free_threshold_rad": 0.2,
        "facing_penalty_span_rad": 1.0,
        "max_imbalance_logit_penalty": 1.5
    }"#,
    )
    .unwrap();
    assert!(ConfigBundle::load_from_dir(&root).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_load_all_workspace_configs_and_deterministic_hashes() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    assert_eq!(bundle.nba_ruleset.rule_id, "nba_2023_24");
    assert_eq!(bundle.fiba_ruleset.rule_id, "fiba_2024");
    assert_eq!(bundle.playbooks.len(), 8);
    assert_eq!(bundle.defenses.len(), 4);
    assert_eq!(bundle.teams.len(), 4);
    assert_eq!(bundle.badges.len(), 8);

    // Verify SlotMetricKey ascending order in all compiled playbooks
    for pb in &bundle.playbooks {
        for sw in &pb.slot_weights {
            assert!(sw.windows(2).all(|w| w[0].0 < w[1].0));
        }
    }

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
    assert!(spec1.to_canonical_le_bytes().len() <= MAX_INIT_SPEC_BYTES);

    // Run a short 50-tick simulation from compiled MatchInitSpecV2
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec1, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..50 {
        let _ = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

#[test]
fn compiled_play_graph_reaches_the_init_spec_and_the_engine() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    // The ATO quick-three playbook carries the opt-in V2 branch graph.
    let ato = bundle
        .playbook_graphs
        .iter()
        .find(|graph| graph.play_id.as_str() == "ato_quick_three")
        .expect("the ATO playbook must declare a V2 graph");
    assert_eq!(ato.initial_node, 0);
    assert!(
        ato.nodes.len() >= 2,
        "the ATO graph needs at least two nodes"
    );
    assert!(
        !ato.edges.is_empty(),
        "the ATO graph must declare conditional edges"
    );
    // Every node must be reachable and the graph must be a DAG.
    ato.validate()
        .expect("the compiled ATO graph must be valid");

    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    assert!(
        spec.playbook_graphs
            .iter()
            .any(|graph| graph.play_id.as_str() == "ato_quick_three"),
        "the compiled graph must be carried into the init spec"
    );
    // The graph must survive the canonical init-spec encoding.
    let bytes = spec.to_canonical_le_bytes();
    assert!(bytes.len() <= MAX_INIT_SPEC_BYTES);
    let decoded = MatchInitSpecV2::from_canonical_le_bytes(&bytes).expect("init spec round trip");
    assert_eq!(decoded, spec);
    assert_eq!(decoded.playbook_graphs.len(), spec.playbook_graphs.len());

    // The engine must accept the graph and use it at runtime.
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..50 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

#[test]
fn compiled_defense_strategy_reaches_the_init_spec_and_the_engine() {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    // The away team declares the P1.6 defense strategy extension.
    let strategy = bundle
        .team_defense_strategies
        .get("mile_high_hub")
        .expect("the away team must declare a defense strategy");
    assert_eq!(
        strategy.domino_rotation,
        [1, 2, 3, 4, 0],
        "the domino rotation must compile from the TOML"
    );
    assert_eq!(strategy.opponent_adjustments.len(), 4);
    assert_eq!(strategy.closing_lineup_ranks, Some([0, 5, 6, 7, 8]));
    assert_eq!(strategy.stagger_groups, vec![[0, 1], [5, 6]]);
    assert!(strategy.sideline_trap_enabled);
    assert_eq!(strategy.possession_platoons, vec![[1, 6]]);
    assert_eq!(
        strategy.lineup_constraints.min_primary_creators, 1,
        "the lineup constraints must compile from the TOML"
    );
    strategy.validate().expect("the strategy must be valid");

    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let defense_strategy = spec
        .defense_strategy
        .as_ref()
        .expect("the strategy must be carried into the init spec");
    // Index 0 is Home, index 1 is Away; only the away team plays one here.
    assert!(defense_strategy.teams[0].is_none());
    assert!(defense_strategy.teams[1].is_some());

    // The strategy must survive the canonical init-spec encoding.
    let bytes = spec.to_canonical_le_bytes();
    assert!(bytes.len() <= MAX_INIT_SPEC_BYTES);
    let decoded = MatchInitSpecV2::from_canonical_le_bytes(&bytes).expect("strategy round trip");
    assert_eq!(decoded, spec);
    assert_eq!(
        decoded.defense_strategy.as_ref().unwrap().teams[1]
            .as_ref()
            .unwrap()
            .domino_rotation,
        [1, 2, 3, 4, 0]
    );
    let decoded_strategy = decoded.defense_strategy.as_ref().unwrap().teams[1]
        .as_ref()
        .unwrap();
    assert_eq!(decoded_strategy.closing_lineup_ranks, Some([0, 5, 6, 7, 8]));
    assert_eq!(decoded_strategy.stagger_groups, vec![[0, 1], [5, 6]]);
    assert!(decoded_strategy.sideline_trap_enabled);
    assert_eq!(decoded_strategy.possession_platoons, vec![[1, 6]]);
    assert!(decoded_strategy
        .opponent_adjustments
        .iter()
        .any(|adjustment| {
            adjustment.adjustment == OpponentAdjustmentV2::DoubleOnCatch
                && adjustment.target == Some(0)
        }));
    assert!(decoded_strategy
        .opponent_adjustments
        .iter()
        .any(|adjustment| { adjustment.adjustment == OpponentAdjustmentV2::HackTarget }));

    // The engine must accept the strategy.
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..50 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

#[test]
fn attribute_keys_follow_wire_order_and_bind_real_playbook_roles() {
    use hoops_core::tactics::{assign_playbook_roles, eval_role_weight_metric, eval_slot_metric};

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
    for key in 0..=6 {
        assert!((0.0..=100.0).contains(&eval_role_weight_metric(hub, key)));
    }
    assert_eq!(eval_slot_metric(hub, 1), hub.physical.wingspan_cm);

    let play = bundle
        .playbooks
        .iter()
        .find(|p| p.play_id.as_str() == "high_post_hub")
        .unwrap();
    let players = spec.home_team.players[..5]
        .iter()
        .enumerate()
        .map(|(slot, player)| (slot as u8, player))
        .collect::<Vec<_>>();
    assert_eq!(assign_playbook_roles(play, &players)[4], 4);
    assert!(hub.display_name.contains("Jokic"));
}

#[test]
fn slot_metric_keys_use_single_wire_namespace_and_normalize_physical_roles() {
    use hoops_core::tactics::{eval_role_weight_metric, eval_slot_metric};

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
    assert!(resolve_metric_key(&RawMetricKey::Id(70)).is_err());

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
    assert_eq!(eval_role_weight_metric(&player, 0), 0.0);
    assert_eq!(eval_role_weight_metric(&player, 1), 0.0);
    assert_eq!(eval_role_weight_metric(&player, 2), 0.0);
    assert_eq!(eval_role_weight_metric(&player, 3), 0.0);
    assert_eq!(eval_role_weight_metric(&player, 4), 0.0);
    player.physical.height_cm = 218.0;
    player.physical.wingspan_cm = 235.0;
    player.physical.standing_reach_cm = 290.0;
    player.physical.weight_kg = 128.0;
    player.physical.age = 42;
    assert_eq!(eval_role_weight_metric(&player, 0), 100.0);
    assert_eq!(eval_role_weight_metric(&player, 1), 100.0);
    assert_eq!(eval_role_weight_metric(&player, 2), 100.0);
    assert_eq!(eval_role_weight_metric(&player, 3), 100.0);
    assert_eq!(eval_role_weight_metric(&player, 4), 100.0);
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
        if buzzer_beater_in_flight {
            // The tie was staged while a shot released before the horn was still in the
            // air; that basket counts, so no overtime is the correct ruling here.
            assert_eq!(
                ot_periods, 0,
                "{rule}: a made buzzer-beater must not be followed by overtime"
            );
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
    spec.away_team.tactics.defensive_gameplan_id = GameplanId::new("zone_2_3").unwrap();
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
