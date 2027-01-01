use crate::common;
use common::{make_init_spec, make_init_spec_with_ruleset};
use hoops_core::execution_hooks::{
    DecisionPoint, MatchPolicies, MovementChoice, OnBallAction, OnBallCadence, OnBallMovement,
    PolicyRegistry, TeamSide,
};
use hoops_core::intent_state::EngineIntentState;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::tactics::CandidateAction;
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_TAG;
use hoops_core::wire_schema_v1::state::SHOT_LIFECYCLE_TAG;
use hoops_core::*;

fn shoot_policies() -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("always_open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<OnBallAction, _>("always_shoot", |req, _| {
            Ok(req
                .candidates
                .iter()
                .find(|a| matches!(a, CandidateAction::Shoot))
                .copied())
        })
        .unwrap();
    registry
        .register::<OnBallMovement, _>("hold_spot", |req, _| {
            Ok(Some(MovementChoice {
                target_m: req.observation.position_m,
                action: Some(PlayerActionState::Idle),
                tempo: 0.0,
                cut: None,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "always_open")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "always_shoot")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallMovement::ID, "hold_spot")
        .unwrap();
    policies
}

fn controlled_shot_fixture(
    seed: u64,
    shot_release_duration_ds: u16,
    dribble_status: DribbleStatus,
    airborne: bool,
) -> (MatchInitSpecV2, SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "h", "a", 12);
    spec.tunables.physics.shot_release_duration_ds = shot_release_duration_ds;
    let mut sink = VecSimSink::default();
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut sink, shoot_policies()).unwrap();
    engine.state.sim_tick = 100;
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 4_800, Some(180));

    let positions = [
        (7.5, 0.0),
        (5.5, -5.0),
        (6.0, 5.0),
        (9.5, 5.5),
        (9.5, -5.5),
        // Keep defenders clear of contact and landing-zone radii for clean controlled shots.
        (2.0, 0.0),
        (2.5, -4.5),
        (2.5, 4.5),
        (4.0, 5.5),
        (4.0, -5.5),
    ];
    for (slot, (x, y)) in positions.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[slot / 5].active_lineup_slots[slot % 5]);
        let p = &mut engine.state.players[r];
        p.x_m = x;
        p.y_m = y;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.z_m = 0.0;
        p.vz_m_s = 0.0;
        p.action_state = PlayerActionState::Idle;
        p.action_timer_ds = 0;
        p.shot_windup_ticks = 0;
    }

    let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    let rim = engine.geom.rim_xy(1.0);
    {
        let p = &mut engine.state.players[shooter];
        p.facing_rad = libm::atan2(rim.1 - p.y_m, rim.0 - p.x_m);
        p.feet_set_ticks = 6;
        p.footwork = FootworkRecord {
            dribble_status,
            gather_tick: Some(90),
            gather_game_clock_ds: Some(4_810),
            pivot_pos_mm: Some((7_500, 0)),
            ..FootworkRecord::default()
        };
        if airborne {
            p.z_m = 0.45;
            p.vz_m_s = 1.9;
        }
    }
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = if dribble_status == DribbleStatus::Dribbling {
        BallState::Dribble
    } else {
        BallState::Held
    };
    engine.state.ball.position_m = [
        7.5,
        0.0,
        if dribble_status == DribbleStatus::Dribbling {
            0.90
        } else {
            1.22
        },
    ];
    engine.state.ball.velocity_m_s = [0.0; 3];
    (spec, engine, sink)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[test]
fn standalone_game_state_and_v2_checkpoint_roundtrip_with_shl1_extension() {
    let spec = make_init_spec(42);
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new(&spec, &mut sink).unwrap();

    // 1. Frozen V2 per-player, PendingShotRelease, and BallRuntimeState codecs are unaffected.
    let player_bytes = engine.state.players[0].to_canonical_le_bytes();
    assert_eq!(
        PlayerRuntimeState::from_canonical_le_bytes(&player_bytes).unwrap(),
        engine.state.players[0]
    );
    let pending = PendingShotRelease {
        shooter_roster_idx: 0,
        is_catch_and_shoot: true,
        deferred_foul: None,
    };
    let pending_bytes = pending.to_canonical_le_bytes();
    assert_eq!(pending_bytes, vec![0, 1, 0]);
    assert_eq!(
        PendingShotRelease::from_canonical_le_bytes(&pending_bytes).unwrap(),
        pending
    );
    let mut ball = engine.state.ball.clone();
    ball.pending_release = Some(pending);
    let ball_bytes = ball.to_canonical_le_bytes();
    assert_eq!(
        BallRuntimeState::from_canonical_le_bytes(&ball_bytes).unwrap(),
        ball
    );

    // 2. Inactive ShotLifecycleState emits NO SHL1 tag and preserves canonical bytes.
    let base_state_bytes = engine.state.try_to_canonical_le_bytes().expect("encode");
    assert!(find_subslice(&base_state_bytes, SHOT_LIFECYCLE_TAG).is_none());
    let base_hash = compute_state_hash(&engine.state);

    // 3. Standalone GameState with SHL1 (and with TRL1 + SHL1) round-trips cleanly
    //    and changes canonical state hash for every lifecycle field change.
    let mut state_gp = engine.state.clone();
    state_gp.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::GroundPrep,
        takeoff_at_tick: Some(101),
        release_at_tick: Some(103),
        takeoff_snapshot: None,
    };
    let gp_bytes = state_gp.try_to_canonical_le_bytes().expect("encode");
    assert!(find_subslice(&gp_bytes, SHOT_LIFECYCLE_TAG).is_some());
    assert_eq!(
        GameState::from_canonical_le_bytes(&gp_bytes).unwrap(),
        state_gp
    );
    let gp_hash = compute_state_hash(&state_gp);
    assert_ne!(gp_hash, base_hash, "canonical hash must include ShotPhase");

    let mut state_takeoff_diff = state_gp.clone();
    state_takeoff_diff.shot_lifecycle.takeoff_at_tick = Some(102);
    assert_ne!(
        compute_state_hash(&state_takeoff_diff),
        gp_hash,
        "canonical hash must include takeoff_at_tick"
    );

    let mut state_release_diff = state_gp.clone();
    state_release_diff.shot_lifecycle.release_at_tick = Some(104);
    assert_ne!(
        compute_state_hash(&state_release_diff),
        gp_hash,
        "canonical hash must include release_at_tick"
    );

    let mut state_air = state_gp.clone();
    state_air.shot_lifecycle.phase = ShotPhase::AirRise;
    assert_ne!(
        compute_state_hash(&state_air),
        gp_hash,
        "canonical hash must distinguish GroundPrep vs AirRise"
    );

    // Standalone GameState with TRL1 + SHL1 preserves extension ordering TRL1 -> SHL1.
    let mut state_both = state_gp.clone();
    let trl = TransitionLanes {
        possession_id: 7,
        side: 0,
        lineup: [0, 1, 2, 3, 4],
        lanes: [5, 0, 1, 2, 4],
        rim_y_positive: true,
    };
    state_both.transition_lanes = Some(trl);
    let both_bytes = state_both.try_to_canonical_le_bytes().expect("encode");
    let trl_pos = find_subslice(&both_bytes, b"TRL1").expect("TRL1 tag");
    let shl_pos = find_subslice(&both_bytes, SHOT_LIFECYCLE_TAG).expect("SHL1 tag");
    assert!(shl_pos > trl_pos, "SHL1 must follow TRL1 in GameState");
    assert_eq!(
        GameState::from_canonical_le_bytes(&both_bytes).unwrap(),
        state_both
    );

    // 4. EngineCheckpointSnapshotV2 round-trips across TRL1 / SHL1 / INT1 combinations
    //    with SHL1 strictly after TRL1 and before INT1.
    for (has_trl, has_shl, has_int) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (true, true, false),
        (false, true, true),
        (true, false, true),
        (true, true, true),
    ] {
        let mut cp = engine.capture_checkpoint_snapshot();
        cp.state.transition_lanes = has_trl.then_some(trl);
        cp.state.shot_lifecycle = if has_shl {
            ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(55),
                release_at_tick: Some(57),
                takeoff_snapshot: None,
            }
        } else {
            ShotLifecycleState::default()
        };
        cp.intent = has_int.then(EngineIntentState::initial);

        let bytes = cp.try_to_canonical_le_bytes().expect("encode");
        let trl_idx = find_subslice(&bytes, b"TRL1");
        let shl_idx = find_subslice(&bytes, SHOT_LIFECYCLE_TAG);
        let int_idx = find_subslice(&bytes, INTENT_STATE_TAG);
        assert_eq!(trl_idx.is_some(), has_trl);
        assert_eq!(shl_idx.is_some(), has_shl);
        assert_eq!(int_idx.is_some(), has_int);
        if let (Some(t), Some(s)) = (trl_idx, shl_idx) {
            assert!(s > t, "SHL1 must follow TRL1 in EngineCheckpointSnapshotV2");
        }
        if let (Some(s), Some(i)) = (shl_idx, int_idx) {
            assert!(
                s < i,
                "SHL1 must precede INT1 in EngineCheckpointSnapshotV2"
            );
        }

        let decoded = EngineCheckpointSnapshotV2::decode_compat(&bytes).expect("decode v2");
        assert_eq!(decoded, cp);
        assert_eq!(decoded.try_to_canonical_le_bytes().expect("encode"), bytes);
    }

    // 5. Rejections: invalid ShotPhase enum byte, non-canonical all-none SHL1,
    //    truncation, and wrong extension order (SHL1 before TRL1).
    let mut bad_phase = gp_bytes.clone();
    let shl_start = find_subslice(&bad_phase, SHOT_LIFECYCLE_TAG).unwrap();
    bad_phase[shl_start + 4] = 3;
    assert_eq!(
        GameState::from_canonical_le_bytes(&bad_phase),
        Err(DecodeError::InvalidEnumValue {
            field: "ShotPhase",
            value: 3,
        })
    );

    let mut non_canonical_none = base_state_bytes.clone();
    non_canonical_none.extend_from_slice(SHOT_LIFECYCLE_TAG);
    ShotLifecycleState::default().write_canonical_le(&mut non_canonical_none);
    assert_eq!(
        GameState::from_canonical_le_bytes(&non_canonical_none),
        Err(DecodeError::InvalidFieldValue {
            field: "ShotLifecycleState",
        })
    );

    let mut cp_with_shl = engine.capture_checkpoint_snapshot();
    cp_with_shl.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: None,
        release_at_tick: Some(77),
        takeoff_snapshot: None,
    };
    cp_with_shl.intent = None;
    let cp_shl_bytes = cp_with_shl.try_to_canonical_le_bytes().expect("encode");
    assert!(
        EngineCheckpointSnapshotV2::decode_compat(&cp_shl_bytes[..cp_shl_bytes.len() - 1]).is_err()
    );

    // Swapped order (SHL1 before TRL1) must be rejected.
    let mut swapped = base_state_bytes.clone();
    swapped.extend_from_slice(SHOT_LIFECYCLE_TAG);
    state_gp.shot_lifecycle.write_canonical_le(&mut swapped);
    swapped.extend_from_slice(b"TRL1");
    trl.write_canonical_le(&mut swapped);
    assert!(GameState::from_canonical_le_bytes(&swapped).is_err());

    // 6. Legacy V1 checkpoint compatibility remains unchanged.
    let legacy_v1_cp = include_bytes!("../fixtures/legacy_v1/engine_checkpoint_v1.bin");
    let decoded_v1 = EngineCheckpointSnapshotV2::decode_compat(legacy_v1_cp).expect("v1 compat");
    assert_eq!(
        decoded_v1.state.shot_lifecycle,
        ShotLifecycleState::default()
    );
}

#[test]
fn legacy_v2_mid_windup_checkpoint_preserves_countdown_and_foul_semantics() {
    let (spec, mut engine, mut sink) =
        controlled_shot_fixture(77, 3, DribbleStatus::AirborneWithBall, false);
    let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);

    // Simulate a pre-SHL1 V2 checkpoint captured mid-windup: pending_release is Some,
    // shot_windup_ticks == 2, upward takeoff vz already set, and shot_lifecycle is default
    // so NO SHL1 extension is written.
    {
        let p = &mut engine.state.players[shooter];
        p.action_state = PlayerActionState::ShootJumper;
        p.shot_windup_ticks = 2;
        p.z_m = 0.0;
        p.vz_m_s = 2.8;
        p.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        p.footwork.jump_tick = Some(99);
    }
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter as u8,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });
    engine.state.shot_lifecycle = ShotLifecycleState::default();

    let bytes = engine
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode");
    assert!(
        find_subslice(&bytes, SHOT_LIFECYCLE_TAG).is_none(),
        "historical mid-windup V2 checkpoint has no SHL1 tail"
    );

    let decoded = EngineCheckpointSnapshotV2::decode_compat(&bytes).expect("decode legacy v2");
    assert!(decoded.state.ball.pending_release.is_some());
    assert_eq!(decoded.state.players[shooter].shot_windup_ticks, 2);
    assert_eq!(
        decoded.state.shot_lifecycle,
        ShotLifecycleState::default(),
        "must NOT silently promote legacy mid-windup checkpoint to GroundPrep or AirRise"
    );

    // Restored engine continues exact legacy countdown: tick 100 -> windup 1, tick 101 -> release!
    let mut restored =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded.clone(), &mut sink).unwrap();
    assert!(matches!(
        restored.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(restored.state.ball.pending_release.is_some());
    assert_eq!(restored.state.players[shooter].shot_windup_ticks, 1);
    assert_eq!(
        restored.state.shot_lifecycle.phase,
        ShotPhase::None,
        "legacy countdown stays in ShotPhase::None"
    );
    assert!(
        restored.state.players[shooter].z_m > 0.0,
        "legacy takeoff vz integrates on the restored tick"
    );
    assert!(!sink
        .events
        .iter()
        .any(|e| matches!(e.payload, GameRecordEventPayload::ShotReleased { .. })));

    assert!(matches!(
        restored.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(restored.state.ball.pending_release.is_none());
    assert_eq!(restored.state.players[shooter].shot_windup_ticks, 0);
    assert_eq!(restored.state.shot_lifecycle, ShotLifecycleState::default());
    let release_tick = sink
        .events
        .iter()
        .find_map(|e| match e.payload {
            GameRecordEventPayload::ShotReleased {
                shooter_roster_idx, ..
            } if shooter_roster_idx == shooter as u8 => Some(e.tick),
            _ => None,
        })
        .expect("legacy mid-windup checkpoint must release on countdown zero");
    assert_eq!(release_tick, 101);

    // Also verify that contact during a decoded legacy (no-SHL1) mid-windup checkpoint
    // still produces a deferred shooting foul rather than losing legacy foul semantics.
    let mut saw_legacy_shooting_foul = false;
    for seed in 0..400u64 {
        let (foul_spec, mut foul_eng, _) =
            controlled_shot_fixture(seed, 3, DribbleStatus::AirborneWithBall, false);
        let shooter_idx = usize::from(foul_eng.state.team_states[0].active_lineup_slots[0]);
        let defender_idx = usize::from(foul_eng.state.team_states[1].active_lineup_slots[0]);
        let shooter_r = foul_eng.teams[0].players[shooter_idx % 15]
            .physical
            .collision_radius_m();
        let defender_r = foul_eng.teams[1].players[defender_idx % 15]
            .physical
            .collision_radius_m();
        let rim = foul_eng.geom.rim_xy(1.0);
        {
            let p = &mut foul_eng.state.players[shooter_idx];
            p.x_m = rim.0 - 1.1;
            p.y_m = 0.0;
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
            p.action_state = PlayerActionState::ShootJumper;
            p.shot_windup_ticks = 2;
            p.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        }
        {
            let d = &mut foul_eng.state.players[defender_idx];
            d.x_m = rim.0 - 1.1 - (shooter_r + defender_r) * 0.8;
            d.y_m = 0.0;
            d.vx_m_s = 1.5;
            d.vy_m_s = 0.0;
            d.facing_rad = core::f64::consts::PI;
            d.action_state = PlayerActionState::ContestJump;
            d.lgp_established_tick = None;
        }
        foul_eng.state.ball.position_m = [rim.0 - 1.1, 0.0, 1.9];
        foul_eng.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter_idx as u8,
            is_catch_and_shoot: true,
            deferred_foul: None,
        });
        foul_eng.state.shot_lifecycle = ShotLifecycleState::default();

        let cp_bytes = foul_eng
            .capture_checkpoint_snapshot()
            .try_to_canonical_le_bytes()
            .expect("encode");
        assert!(find_subslice(&cp_bytes, SHOT_LIFECYCLE_TAG).is_none());
        let decoded_cp = EngineCheckpointSnapshotV2::decode_compat(&cp_bytes).unwrap();
        let mut foul_sink = VecSimSink::default();
        let mut restored_foul =
            SimulationEngine::from_checkpoint_snapshot(&foul_spec, decoded_cp, &mut foul_sink)
                .unwrap();
        let _ = restored_foul.step(&mut foul_sink);
        if let Some(df) = restored_foul
            .state
            .ball
            .pending_release
            .and_then(|p| p.deferred_foul)
        {
            assert_eq!(df.call.rule_code, RuleCode::FOUL_SHOOTING);
            assert!(df.call.is_shooting_foul);
            saw_legacy_shooting_foul = true;
            break;
        }
    }
    assert!(
        saw_legacy_shooting_foul,
        "legacy mid-windup V2 checkpoint must preserve shooting-foul adjudication"
    );
}

#[test]
fn shot_lifecycle_windup_boundaries_0_1_2_3_and_footwork_orthogonality() {
    // Windup = 0 (pivot already lifted -> immediate release on start_tick = 100)
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::Gathered, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.players[shooter]
            .footwork
            .pivot_lifted_for_shot_or_pass = true;
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        assert_eq!(
            engine.state.players[shooter].footwork.release_tick,
            Some(100)
        );
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
                if shooter_roster_idx == shooter as u8 && e.tick == 100
        )));
    }

    // Windup = 1 from Dribbling: immediate gather preserved in GroundPrep on tick 100,
    // takeoff (AirRise + vertical rise) and release both happen on tick 101.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 1, DribbleStatus::Dribbling, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(engine.state.sim_tick, 101);
        assert!(engine.state.ball.pending_release.is_some());
        assert_eq!(
            engine.state.shot_lifecycle,
            ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(101),
                release_at_tick: Some(101),
                takeoff_snapshot: None,
            }
        );
        let p = &engine.state.players[shooter];
        assert_eq!(p.shot_windup_ticks, 1);
        assert_eq!(
            p.z_m, 0.0,
            "GroundPrep must stay grounded until takeoff_at_tick"
        );
        assert_eq!(p.vz_m_s, 0.0, "GroundPrep must not inject takeoff vz early");
        assert_eq!(
            p.footwork.dribble_status,
            DribbleStatus::Gathered,
            "Dribbling must still register immediate gather on start_tick"
        );
        assert_eq!(p.footwork.gather_tick, Some(100));
        assert_eq!(p.footwork.jump_tick, None);

        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        assert!(
            engine.state.players[shooter].z_m > 0.0,
            "takeoff_at_tick=101 must transition to AirRise before vertical integration"
        );
        assert_eq!(engine.state.players[shooter].footwork.jump_tick, Some(101));
        assert_eq!(
            engine.state.players[shooter].footwork.release_tick,
            Some(101)
        );
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
                if shooter_roster_idx == shooter as u8 && e.tick == 101
        )));
    }

    // Windup = 2 from LiveTripleThreat: T+1 is the real grounded preparation tick;
    // takeoff occurs at T+2 and release remains authoritative at T+2.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 2, DribbleStatus::LiveTripleThreat, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            engine.state.shot_lifecycle,
            ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(102),
                release_at_tick: Some(102),
                takeoff_snapshot: None,
            }
        );
        assert_eq!(
            engine.state.players[shooter].footwork.dribble_status,
            DribbleStatus::LiveTripleThreat,
            "ordinary grounded LiveTripleThreat must be preserved in GroundPrep"
        );
        assert_eq!(engine.state.players[shooter].z_m, 0.0);
        assert_eq!(engine.state.players[shooter].vz_m_s, 0.0);
        assert!(
            (engine.state.ball.position_m[2] - 1.30).abs() < 1.0e-9,
            "ball_z={} phase={:?} pending={:?}",
            engine.state.ball.position_m[2],
            engine.state.shot_lifecycle.phase,
            engine.state.ball.pending_release
        );
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 2);

        // Tick 101: the full movement/CCD pass executes while still grounded.
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(engine.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
        assert_eq!(engine.state.players[shooter].z_m, 0.0);
        assert_eq!(engine.state.players[shooter].vz_m_s, 0.0);

        // Tick 102: takeoff and release share the authority tick.
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        assert_eq!(
            engine.state.players[shooter].footwork.release_tick,
            Some(102)
        );
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
                if shooter_roster_idx == shooter as u8 && e.tick == 102
        )));
    }

    // Windup = 3 from Gathered: T+1 is GroundPrep, T+2 takes off, T+3 releases.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::Gathered, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.players[shooter].footwork.pivot_foot = PivotFoot::Left;

        // Tick 100 -> GroundPrep
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            engine.state.shot_lifecycle,
            ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(102),
                release_at_tick: Some(103),
                takeoff_snapshot: None,
            }
        );
        assert!(
            !engine.state.players[shooter]
                .footwork
                .pivot_lifted_for_shot_or_pass
        );
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 3);

        // Tick 101 -> GroundPrep movement pass.
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(engine.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
        assert_eq!(engine.state.players[shooter].z_m, 0.0);

        // Tick 102 -> AirRise (remaining 1)
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(engine.state.shot_lifecycle.phase, ShotPhase::AirRise);
        assert!(
            engine.state.players[shooter]
                .footwork
                .pivot_lifted_for_shot_or_pass
        );
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 1);
        let z_102 = engine.state.players[shooter].z_m;
        assert!(z_102 > 0.0);

        // Tick 103 -> release!
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        assert_eq!(
            engine.state.players[shooter].footwork.release_tick,
            Some(103)
        );
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
                if shooter_roster_idx == shooter as u8 && e.tick == 103
        )));
    }

    // Already airborne at start_tick: enters AirRise directly with takeoff_at_tick = None.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 2, DribbleStatus::AirborneWithBall, true);
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            engine.state.shot_lifecycle,
            ShotLifecycleState {
                phase: ShotPhase::AirRise,
                takeoff_at_tick: None,
                release_at_tick: Some(102),
                takeoff_snapshot: None,
            }
        );
    }
}

#[test]
fn layup_and_dunk_skip_jump_shot_ground_prep() {
    for (distance, dunk_rating) in [(1.8, 0_u8), (0.7, 80_u8)] {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::LiveTripleThreat, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        let rim = engine.geom.rim_xy(1.0);
        engine.teams[0].players[shooter % 15].attributes[AttrIdx::Dunk] = dunk_rating;
        {
            let p = &mut engine.state.players[shooter];
            p.x_m = rim.0 - distance;
            p.y_m = rim.1;
            p.facing_rad = 0.0;
        }

        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            engine.state.shot_lifecycle.phase,
            ShotPhase::AirRise,
            "near-rim finishes must not enter jump-shot GroundPrep"
        );
        assert!(engine.state.players[shooter].shot_windup_ticks > 0);
        assert!(engine.state.players[shooter].shot_windup_ticks <= 3);
    }
}

#[test]
fn ground_prep_ball_is_held_at_chest_height_until_air_rise() {
    // 1. Multi-tick grounded GroundPrep (takeoff_at_tick > sim_tick): no general translation,
    //    no auto-dribble conversion, no landing-zone foul, and contact is NOT converted to a
    //    deferred FOUL_SHOOTING based on pending_release alone.
    for seed in 0..80u64 {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(seed, 3, DribbleStatus::LiveTripleThreat, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[0]);
        let shooter_radius = engine.teams[0].players[shooter % 15]
            .physical
            .collision_radius_m();
        let defender_radius = engine.teams[1].players[defender % 15]
            .physical
            .collision_radius_m();

        // Set up grounded GroundPrep with takeoff scheduled on a later tick (102 > 100).
        let start_x = engine.state.players[shooter].x_m;
        let start_y = engine.state.players[shooter].y_m;
        {
            let p = &mut engine.state.players[shooter];
            p.action_state = PlayerActionState::ShootJumper;
            p.shot_windup_ticks = 3;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
        }
        // Defender drives into shooter to force physical contact during GroundPrep.
        {
            let d = &mut engine.state.players[defender];
            d.x_m = start_x - (shooter_radius + defender_radius) * 0.85;
            d.y_m = start_y;
            d.vx_m_s = 1.6;
            d.vy_m_s = 0.0;
            d.facing_rad = 0.0;
            d.lgp_established_tick = None;
        }
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter as u8,
            is_catch_and_shoot: false,
            deferred_foul: None,
        });
        engine.state.shot_lifecycle = ShotLifecycleState {
            phase: ShotPhase::GroundPrep,
            takeoff_at_tick: Some(102),
            release_at_tick: Some(103),
            takeoff_snapshot: None,
        };

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        assert!(
            engine
                .state
                .ball
                .pending_release
                .and_then(|p| p.deferred_foul)
                .is_none(),
            "GroundPrep contact must NOT be converted to a deferred shooting foul (seed={seed})"
        );
        if let Some(ruling) = &engine.state.active_pending_ruling {
            assert_ne!(
                ruling.perceived_call.rule_code,
                RuleCode::FOUL_SHOOTING,
                "GroundPrep contact must not emit FOUL_SHOOTING"
            );
            // Any stoppage foul during GroundPrep must cleanly clear shot-owned state.
            assert!(engine.state.ball.pending_release.is_none());
            assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
            assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        } else {
            assert_eq!(engine.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
            assert_eq!(engine.state.players[shooter].z_m, 0.0);
            assert_eq!(engine.state.players[shooter].vz_m_s, 0.0);
            assert_eq!(
                engine.state.players[shooter].footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
            );
            assert_eq!(
                engine.state.players[shooter].action_state,
                PlayerActionState::ShootJumper
            );
        }
    }

    // 2. Stationary multi-tick GroundPrep with no defender contact stays planted (no translation).
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::LiveTripleThreat, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        let (x0, y0) = (
            engine.state.players[shooter].x_m,
            engine.state.players[shooter].y_m,
        );
        engine.state.players[shooter].action_state = PlayerActionState::ShootJumper;
        engine.state.players[shooter].shot_windup_ticks = 3;
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter as u8,
            is_catch_and_shoot: false,
            deferred_foul: None,
        });
        engine.state.shot_lifecycle = ShotLifecycleState {
            phase: ShotPhase::GroundPrep,
            takeoff_at_tick: Some(102),
            release_at_tick: Some(103),
            takeoff_snapshot: None,
        };

        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let p = &engine.state.players[shooter];
        assert_eq!(engine.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
        assert!(
            libm::hypot(p.x_m - x0, p.y_m - y0) < 1.0e-6,
            "grounded GroundPrep must not translate generally"
        );
        assert_eq!(p.z_m, 0.0);
        assert_eq!(p.vz_m_s, 0.0);
        assert_eq!(p.footwork.dribble_status, DribbleStatus::LiveTripleThreat);
        assert_eq!(p.action_state, PlayerActionState::ShootJumper);
    }

    // 3. GroundPrep never bypasses advance_footwork_step: a gathered player displaced >= 0.95m
    //    past an already-used step count still triggers VIO_TRAVEL and clears shot-owned state.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::Gathered, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        {
            let p = &mut engine.state.players[shooter];
            p.action_state = PlayerActionState::ShootJumper;
            p.shot_windup_ticks = 3;
            p.footwork.pivot_foot = PivotFoot::LockedBothFeetAfterStep1JumpStop;
            p.footwork.steps_since_gather = 2;
            // Pivot anchor > 0.95m behind current position so step accounting observes a step.
            p.footwork.pivot_pos_mm = Some((6_200, 0));
        }
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter as u8,
            is_catch_and_shoot: false,
            deferred_foul: None,
        });
        engine.state.shot_lifecycle = ShotLifecycleState {
            phase: ShotPhase::GroundPrep,
            takeoff_at_tick: Some(102),
            release_at_tick: Some(103),
            takeoff_snapshot: None,
        };

        let status = engine.step(&mut sink);
        assert!(matches!(status, StepStatus::AwaitingPostWhistle { .. }));
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                if rule_code == RuleCode::VIO_TRAVEL as u16
        )));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
    }

    // 4. Direct-clear branch on pre-release touchdown during AirRise clears shot-owned fields
    //    (including shot_windup_ticks and shot_lifecycle) while preserving footwork telemetry & z/vz.
    {
        let (_, mut engine, mut sink) =
            controlled_shot_fixture(42, 3, DribbleStatus::AirborneWithBall, false);
        let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        {
            let p = &mut engine.state.players[shooter];
            p.action_state = PlayerActionState::ShootJumper;
            p.shot_windup_ticks = 2;
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
            p.footwork.pivot_foot = PivotFoot::Left;
            p.footwork.pivot_lifted_for_shot_or_pass = true;
            p.footwork.foot_touched_down_while_lifted = true;
            p.footwork.jump_tick = Some(99);
            p.footwork.release_tick = None;
        }
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter as u8,
            is_catch_and_shoot: false,
            deferred_foul: None,
        });
        engine.state.shot_lifecycle = ShotLifecycleState {
            phase: ShotPhase::AirRise,
            takeoff_at_tick: Some(99),
            release_at_tick: Some(102),
            takeoff_snapshot: None,
        };

        let status = engine.step(&mut sink);
        assert!(matches!(status, StepStatus::AwaitingPostWhistle { .. }));
        assert!(engine.state.ball.pending_release.is_none());
        assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
        assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
        assert!(
            engine.state.players[shooter]
                .footwork
                .foot_touched_down_while_lifted
        );
        assert!(sink.events.iter().any(|e| matches!(
            e.payload,
            GameRecordEventPayload::ViolationTriggered {
                rule_code,
                footwork,
                ..
            } if rule_code == RuleCode::VIO_TRAVEL as u16 && (footwork.footwork_flags & 0x08) != 0
        )));
    }
}

#[test]
fn real_checkpoint_restore_in_ground_prep_and_air_rise_matches_uninterrupted_run() {
    let (spec, mut live, mut live_sink) =
        controlled_shot_fixture(42, 3, DribbleStatus::Dribbling, false);
    let shooter = usize::from(live.state.team_states[0].active_lineup_slots[0]);

    // Tick 100: enters GroundPrep.
    assert!(matches!(
        live.step(&mut live_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(live.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    assert_eq!(live.state.shot_lifecycle.takeoff_at_tick, Some(102));
    assert_eq!(live.state.shot_lifecycle.release_at_tick, Some(103));
    assert_eq!(live.state.players[shooter].z_m, 0.0);

    // Capture and restore a real V2 checkpoint during GroundPrep.
    let gp_bytes = live
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode");
    assert!(find_subslice(&gp_bytes, SHOT_LIFECYCLE_TAG).is_some());
    let gp_cp = EngineCheckpointSnapshotV2::decode_compat(&gp_bytes).unwrap();
    assert_eq!(gp_cp.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    let mut from_gp_sink = VecSimSink::default();
    let mut from_gp =
        SimulationEngine::from_checkpoint_snapshot(&spec, gp_cp, &mut from_gp_sink).unwrap();

    // Tick 101: GroundPrep receives a real kinematic update; tick 102 transitions to AirRise.
    assert!(matches!(
        live.step(&mut live_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(matches!(
        from_gp.step(&mut from_gp_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(live.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    assert_eq!(live.state.shot_lifecycle.takeoff_at_tick, Some(102));
    assert_eq!(from_gp.state.shot_lifecycle, live.state.shot_lifecycle);
    assert_eq!(live.state.players[shooter].z_m, 0.0);

    // Tick 102: both transition GroundPrep -> AirRise identically before vertical integration.
    let live_ev_before_102 = live_sink.events.len();
    assert!(matches!(
        live.step(&mut live_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(matches!(
        from_gp.step(&mut from_gp_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(live.state.shot_lifecycle.phase, ShotPhase::AirRise);
    assert_eq!(from_gp.state.shot_lifecycle, live.state.shot_lifecycle);
    assert!(live.state.players[shooter].z_m > 0.0);
    assert_eq!(
        compute_state_hash(&from_gp.state),
        compute_state_hash(&live.state)
    );
    assert_eq!(from_gp_sink.events, live_sink.events[live_ev_before_102..]);

    // Capture and restore a real V2 checkpoint during AirRise (after tick 102).
    let air_bytes = live
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode");
    assert!(find_subslice(&air_bytes, SHOT_LIFECYCLE_TAG).is_some());
    let air_cp = EngineCheckpointSnapshotV2::decode_compat(&air_bytes).unwrap();
    assert_eq!(air_cp.state.shot_lifecycle.phase, ShotPhase::AirRise);
    let mut from_air_sink = VecSimSink::default();
    let mut from_air =
        SimulationEngine::from_checkpoint_snapshot(&spec, air_cp, &mut from_air_sink).unwrap();

    // Ticks 103: live, GroundPrep-restored, and AirRise-restored must match bit-for-bit!
    {
        let expected_tick = 103u32;
        let live_ev_before = live_sink.events.len();
        let gp_ev_before = from_gp_sink.events.len();
        let air_ev_before = from_air_sink.events.len();

        assert!(matches!(
            live.step(&mut live_sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(matches!(
            from_gp.step(&mut from_gp_sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(matches!(
            from_air.step(&mut from_air_sink),
            StepStatus::TickCompleted { .. }
        ));

        let live_hash = compute_state_hash(&live.state);
        assert_eq!(
            compute_state_hash(&from_gp.state),
            live_hash,
            "GroundPrep checkpoint diverged at tick {expected_tick}"
        );
        assert_eq!(
            compute_state_hash(&from_air.state),
            live_hash,
            "AirRise checkpoint diverged at tick {expected_tick}"
        );
        assert_eq!(
            from_gp_sink.events[gp_ev_before..],
            live_sink.events[live_ev_before..]
        );
        assert_eq!(
            from_air_sink.events[air_ev_before..],
            live_sink.events[live_ev_before..]
        );
    }

    assert!(live.state.ball.pending_release.is_none());
    assert_eq!(live.state.shot_lifecycle, ShotLifecycleState::default());
    assert!(live_sink.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
            if shooter_roster_idx == shooter as u8 && e.tick == 103
    )));
}

#[test]
fn shl2_round_trips_and_rejects_invalid_invariants() {
    use hoops_core::wire_schema_v1::state::SHOT_LIFECYCLE_V2_TAG;
    use hoops_core::{DecodeError, TakeoffKinematicsSnapshot};

    let spec = make_init_spec(2026);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    engine.state.sim_tick = 50;
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });

    // Valid AirRise with TakeoffKinematicsSnapshot emits SHL2 (and not SHL1) and round-trips bit-exact.
    let snap = TakeoffKinematicsSnapshot {
        horiz_speed_m_s: 2.75,
        facing_err_rad: 0.42,
        takeoff_tick: 49,
    };
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: Some(49),
        release_at_tick: Some(52),
        takeoff_snapshot: Some(snap),
    };
    let state_bytes = engine
        .state
        .try_to_canonical_le_bytes()
        .expect("valid SHL2 state encodes");
    assert!(find_subslice(&state_bytes, SHOT_LIFECYCLE_V2_TAG).is_some());
    assert!(find_subslice(&state_bytes, SHOT_LIFECYCLE_TAG).is_none());
    let decoded_state =
        GameState::from_canonical_le_bytes(&state_bytes).expect("decode SHL2 state");
    assert_eq!(decoded_state.shot_lifecycle, engine.state.shot_lifecycle);

    let cp = engine.capture_checkpoint_snapshot();
    let cp_bytes = cp
        .try_to_canonical_le_bytes()
        .expect("valid SHL2 checkpoint encodes");
    let decoded_cp = EngineCheckpointSnapshotV2::decode_compat(&cp_bytes).expect("decode SHL2 cp");
    assert_eq!(decoded_cp.state.shot_lifecycle, engine.state.shot_lifecycle);
    assert_eq!(
        decoded_cp.try_to_canonical_le_bytes().expect("re-encode"),
        cp_bytes
    );

    // Invalid invariant 1: GroundPrep with Some(takeoff_snapshot) rejected at serialize boundary.
    let mut bad_gp = engine.state.clone();
    bad_gp.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::GroundPrep,
        takeoff_at_tick: Some(51),
        release_at_tick: Some(53),
        takeoff_snapshot: Some(snap),
    };
    assert!(matches!(
        bad_gp.try_to_canonical_le_bytes(),
        Err(DecodeError::InvalidFieldValue { .. })
    ));

    // Invalid invariant 2: Non-finite takeoff_snapshot field rejected.
    let mut bad_nan = engine.state.clone();
    bad_nan.shot_lifecycle.takeoff_snapshot = Some(TakeoffKinematicsSnapshot {
        horiz_speed_m_s: f64::NAN,
        facing_err_rad: 0.0,
        takeoff_tick: 49,
    });
    assert!(matches!(
        bad_nan.try_to_canonical_le_bytes(),
        Err(DecodeError::NonFiniteValue)
    ));

    // Invalid invariant 3: Negative facing_err_rad rejected, and ShotPhase::None with snapshot rejected.
    let mut bad_neg_err = engine.state.clone();
    bad_neg_err.shot_lifecycle.takeoff_snapshot = Some(TakeoffKinematicsSnapshot {
        horiz_speed_m_s: 1.0,
        facing_err_rad: -0.42,
        takeoff_tick: 49,
    });
    assert!(matches!(
        bad_neg_err.try_to_canonical_le_bytes(),
        Err(DecodeError::InvalidFieldValue { .. })
    ));
    let mut bad_none_with_snap = engine.state.clone();
    bad_none_with_snap.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::None,
        takeoff_at_tick: None,
        release_at_tick: None,
        takeoff_snapshot: Some(snap),
    };
    assert!(matches!(
        bad_none_with_snap.try_to_canonical_le_bytes(),
        Err(DecodeError::InvalidFieldValue { .. })
    ));

    // Invalid invariant 4: takeoff_tick > sim_tick rejected.
    let mut bad_future = engine.state.clone();
    bad_future.shot_lifecycle.takeoff_snapshot = Some(TakeoffKinematicsSnapshot {
        horiz_speed_m_s: 1.0,
        facing_err_rad: 0.1,
        takeoff_tick: 51,
    });
    assert!(matches!(
        bad_future.try_to_canonical_le_bytes(),
        Err(DecodeError::InvalidFieldValue { .. })
    ));
}

#[test]
fn decode_compat_case_a_preserves_original_v2_error_and_case_b_short_circuits() {
    use hoops_core::{DecodeError, TakeoffKinematicsSnapshot};

    let spec = make_init_spec(2027);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    // Case A: Base V2 checkpoint (no TRL1/SHL1/SHL2/INT1 tags) + unknown 4-byte tail "XXXX".
    // decode_compat may try strict V1 fallback, and when V1 fails it MUST return the
    // original V2 TrailingBytes error (not an overwritten V1 error).
    let mut base_cp = engine.capture_checkpoint_snapshot();
    base_cp.intent = None;
    base_cp.state.transition_lanes = None;
    base_cp.state.shot_lifecycle = ShotLifecycleState::default();
    let mut case_a_bytes = base_cp
        .try_to_canonical_le_bytes()
        .expect("encode clean base cp");
    case_a_bytes.extend_from_slice(b"XXXX");
    let err_a = EngineCheckpointSnapshotV2::decode_compat(&case_a_bytes).unwrap_err();
    assert_eq!(
        err_a,
        DecodeError::TrailingBytes { count: 4 },
        "Case A must preserve original V2 TrailingBytes error"
    );

    // Case B1: Partial known tag prefix "SH" (2 bytes) forbids V1 fallback and returns TrailingBytes(2).
    let mut case_b1_bytes = base_cp
        .try_to_canonical_le_bytes()
        .expect("encode clean base cp");
    case_b1_bytes.extend_from_slice(b"SH");
    let err_b1 = EngineCheckpointSnapshotV2::decode_compat(&case_b1_bytes).unwrap_err();
    assert_eq!(err_b1, DecodeError::TrailingBytes { count: 2 });

    // Case B2: After matching SHL2 tag, unknown trailing bytes "ZZZZ" short-circuit without V1 fallback.
    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    engine.state.sim_tick = 10;
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: Some(9),
        release_at_tick: Some(12),
        takeoff_snapshot: Some(TakeoffKinematicsSnapshot {
            horiz_speed_m_s: 1.5,
            facing_err_rad: 0.25,
            takeoff_tick: 9,
        }),
    };
    let mut case_b2_bytes = engine
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode shl2 cp");
    case_b2_bytes.extend_from_slice(b"ZZZZ");
    let err_b2 = EngineCheckpointSnapshotV2::decode_compat(&case_b2_bytes).unwrap_err();
    assert_eq!(err_b2, DecodeError::TrailingBytes { count: 4 });
}

#[test]
fn shl2_payload_bytes_matching_tag_magic_do_not_trigger_false_duplicate_rejection() {
    use hoops_core::TakeoffKinematicsSnapshot;

    let spec = make_init_spec(2028);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    // Craft a finite takeoff_tick whose little-endian 4 bytes literally spell b"SHL1" (0x314C4853)
    // and ensure structured offset-based parsing accepts it without false positive.
    let tag_as_u32 = u32::from_le_bytes(*b"SHL1");
    engine.state.sim_tick = tag_as_u32;
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: Some(tag_as_u32),
        release_at_tick: Some(tag_as_u32 + 2),
        takeoff_snapshot: Some(TakeoffKinematicsSnapshot {
            horiz_speed_m_s: 2.0,
            facing_err_rad: 0.0,
            takeoff_tick: tag_as_u32,
        }),
    };
    let bytes = engine
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode cp with SHL1-like payload");
    let decoded = EngineCheckpointSnapshotV2::decode_compat(&bytes)
        .expect("structured parser must not falsely reject payload bytes matching SHL1");
    assert_eq!(
        decoded
            .state
            .shot_lifecycle
            .takeoff_snapshot
            .unwrap()
            .takeoff_tick,
        tag_as_u32
    );
}

#[test]
fn wrap_angle_pi_and_ground_prep_kinematics_match_predictor() {
    use hoops_core::physics::{
        predict_ground_prep_takeoff, step_ground_prep_kinematics, wrap_angle_pi,
    };
    use hoops_core::ShotKinematicsConfigV1;

    // 1. wrap_angle_pi boundary invariants
    let pi = core::f64::consts::PI;
    assert_eq!(wrap_angle_pi(-0.0).to_bits(), 0.0f64.to_bits());
    assert_eq!(wrap_angle_pi(-pi), pi);
    assert_eq!(wrap_angle_pi(pi), pi);
    assert!((wrap_angle_pi(3.0 * pi) - pi).abs() < 1e-12);
    assert!((wrap_angle_pi(-3.0 * pi) - pi).abs() < 1e-12);
    assert!((wrap_angle_pi(0.5) - 0.5).abs() < 1e-12);

    // 2. step_ground_prep_kinematics brakes speed and turns toward rim
    let cfg = ShotKinematicsConfigV1::default();
    let rim = (12.6, 0.0);
    let mut vx = 0.0;
    let mut vy = 4.0;
    let mut facing = pi / 2.0; // facing +Y, rim is along +X (0 rad)
    step_ground_prep_kinematics(&mut vx, &mut vy, &mut facing, (6.0, 0.0), rim, &cfg, 0.1);
    assert!((vy - (4.0 - cfg.prep_brake_decel_m_s2 * 0.1)).abs() < 1e-12);
    assert!((facing - (pi / 2.0 - cfg.prep_yaw_rate_rad_s * 0.1)).abs() < 1e-12);

    // 3. predict_ground_prep_takeoff converges speed & facing error monotonically
    let snap0 = predict_ground_prep_takeoff(6.0, 0.0, 0.0, 4.0, pi / 2.0, rim, 0, &cfg, 10);
    let snap2 = predict_ground_prep_takeoff(6.0, 0.0, 0.0, 4.0, pi / 2.0, rim, 2, &cfg, 12);
    assert!(snap2.horiz_speed_m_s < snap0.horiz_speed_m_s);
    assert!(snap2.facing_err_rad < snap0.facing_err_rad);
    assert_eq!(snap2.takeoff_tick, 12);
}

#[test]
fn ground_prep_kinematics_zero_drift_when_none_and_brakes_when_enabled() {
    use hoops_core::ShotKinematicsConfigV1;

    // Build a genuine GroundPrep fixture via controlled_shot_fixture (windup=3 -> GroundPrep on tick 100,
    // GroundPrep kinematics on tick 101, AirRise on tick 102).
    let (spec_none, mut eng_none_a, mut sink_none_a) =
        controlled_shot_fixture(3031, 3, DribbleStatus::Dribbling, false);
    let (_, mut eng_none_b, mut sink_none_b) =
        controlled_shot_fixture(3031, 3, DribbleStatus::Dribbling, false);
    let (_, mut eng_some, mut sink_some) =
        controlled_shot_fixture(3031, 3, DribbleStatus::Dribbling, false);
    eng_some.shot_kinematics = Some(ShotKinematicsConfigV1 {
        prep_brake_decel_m_s2: 18.0,
        prep_yaw_rate_rad_s: 12.0,
        ..ShotKinematicsConfigV1::default()
    });
    let _ = spec_none;
    let shooter = usize::from(eng_none_a.state.team_states[0].active_lineup_slots[0]);

    // Tick 100: enters GroundPrep
    let _ = eng_none_a.step(&mut sink_none_a);
    let _ = eng_none_b.step(&mut sink_none_b);
    let _ = eng_some.step(&mut sink_some);
    assert_eq!(eng_none_a.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    assert_eq!(eng_some.state.shot_lifecycle.phase, ShotPhase::GroundPrep);

    // Inject identical lateral velocity & sideways facing right before GroundPrep tick 101
    for eng in [&mut eng_none_a, &mut eng_none_b, &mut eng_some] {
        let p = &mut eng.state.players[shooter];
        p.vx_m_s = 0.0;
        p.vy_m_s = 4.5;
        p.facing_rad = core::f64::consts::FRAC_PI_2;
    }

    // Tick 101: executes GroundPrep kinematics
    let _ = eng_none_a.step(&mut sink_none_a);
    let _ = eng_none_b.step(&mut sink_none_b);
    let _ = eng_some.step(&mut sink_some);

    assert_eq!(
        compute_state_hash(&eng_none_a.state),
        compute_state_hash(&eng_none_b.state),
        "shot_kinematics == None must remain deterministic with zero drift"
    );
    let spd_none = libm::hypot(
        eng_none_a.state.players[shooter].vx_m_s,
        eng_none_a.state.players[shooter].vy_m_s,
    );
    let spd_some = libm::hypot(
        eng_some.state.players[shooter].vx_m_s,
        eng_some.state.players[shooter].vy_m_s,
    );
    assert!(
        (spd_some - 2.7).abs() < 1e-6,
        "18.0 m/s^2 over 0.1s from 4.5 m/s must yield exact 2.7 m/s (unclamped by separation), got {spd_some:.6}"
    );
    assert!(
        (eng_some.state.players[shooter].facing_rad - (core::f64::consts::FRAC_PI_2 - 1.2)).abs()
            < 1e-6,
        "12.0 rad/s yaw rate over 0.1s must rotate facing by 1.2 rad toward rim, got {}",
        eng_some.state.players[shooter].facing_rad
    );
    let _ = spd_none;
}

#[test]
fn phase_d_captures_takeoff_snapshot_and_applies_imbalance_penalty_with_floater_separation() {
    use hoops_core::resolve::{compute_imbalance_logit_pen, ShotForm};
    use hoops_core::{ShotKinematicsConfigV1, TakeoffKinematicsSnapshot};

    // 1. Unit check: imbalance penalty distinguishes Jumper, C&S, Floater, Layup/Dunk (E-7)
    let cfg = ShotKinematicsConfigV1::default();
    let snap = TakeoffKinematicsSnapshot {
        horiz_speed_m_s: 3.2,
        facing_err_rad: 0.85,
        takeoff_tick: 102,
    };
    let pen_pullup = compute_imbalance_logit_pen(snap, ShotForm::Jumper, false, &cfg);
    let pen_cs = compute_imbalance_logit_pen(snap, ShotForm::Jumper, true, &cfg);
    let pen_floater = compute_imbalance_logit_pen(snap, ShotForm::Floater, false, &cfg);
    let pen_layup = compute_imbalance_logit_pen(snap, ShotForm::Layup, false, &cfg);
    assert!(pen_pullup > pen_cs && pen_cs > pen_floater && pen_floater > 0.0);
    assert_eq!(pen_layup, 0.0);

    // 2. End-to-end takeoff capture at advance_shot_phase_before_vertical (SHL2 emitted)
    let (_, mut eng, mut sink) = controlled_shot_fixture(4041, 3, DribbleStatus::Dribbling, false);
    eng.shot_kinematics = Some(cfg);
    let shooter = usize::from(eng.state.team_states[0].active_lineup_slots[0]);

    // Tick 100 -> GroundPrep (takeoff_at_tick=102, release_at_tick=103)
    let _ = eng.step(&mut sink);
    assert_eq!(eng.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    assert!(eng.state.shot_lifecycle.takeoff_snapshot.is_none());

    // Inject lateral motion before Tick 101 (GroundPrep kinematics)
    eng.state.players[shooter].vx_m_s = 0.0;
    eng.state.players[shooter].vy_m_s = 4.0;
    let _ = eng.step(&mut sink);
    assert_eq!(eng.state.shot_lifecycle.phase, ShotPhase::GroundPrep);
    assert!(eng.state.shot_lifecycle.takeoff_snapshot.is_none());

    // Tick 102 -> AirRise: unique capture of TakeoffKinematicsSnapshot & SHL2 round-trip
    let _ = eng.step(&mut sink);
    assert_eq!(eng.state.shot_lifecycle.phase, ShotPhase::AirRise);
    let captured = eng
        .state
        .shot_lifecycle
        .takeoff_snapshot
        .expect("AirRise with shot_kinematics enabled must capture TakeoffKinematicsSnapshot");
    assert_eq!(captured.takeoff_tick, 102);
    assert!(captured.horiz_speed_m_s > 0.0);
    let cp_bytes = eng
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("SHL2 checkpoint encodes");
    let decoded = EngineCheckpointSnapshotV2::decode_compat(&cp_bytes).expect("SHL2 decodes");
    assert_eq!(
        decoded.state.shot_lifecycle.takeoff_snapshot,
        Some(captured)
    );

    // Tick 103 -> release clears shot_lifecycle cleanly
    let _ = eng.step(&mut sink);
    assert_eq!(eng.state.shot_lifecycle, ShotLifecycleState::default());
}

#[test]
fn phase_fg_osh1_srp1_roundtrip_validation_and_v2_tail_evidence() {
    use hoops_core::state::{OffballSpacingHysteresis, ScreenReadPersistence};
    use hoops_core::wire_schema_v1::{
        EngineCheckpointSnapshotV2, OFFBALL_SPACING_HYSTERESIS_TAG, SCREEN_READ_PERSISTENCE_TAG,
    };
    use hoops_spec::DecodeError;

    let (_, mut engine, _) = controlled_shot_fixture(77, 3, DribbleStatus::LiveTripleThreat, false);
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.possession_id = 42;

    // Valid OSH1 + SRP1 round-trip on both GameState and EngineCheckpointSnapshotV2.
    let valid_osh = OffballSpacingHysteresis {
        possession_id: 42,
        active_mask: 0b00101,
        target_xy_m: [[4.5, -3.2], [0.0, 0.0], [6.1, 2.4], [0.0, 0.0], [0.0, 0.0]],
        hold_ticks: [3, 0, 1, 0, 0],
    };
    let valid_srp = ScreenReadPersistence {
        side: CommandSide::Home,
        hold_ticks: 4,
    };
    engine.state.offball_spacing_hysteresis = Some(Box::new(valid_osh));
    engine.state.screen_read_persistence = Some(valid_srp);

    let gs_bytes = engine
        .state
        .try_to_canonical_le_bytes()
        .expect("valid OSH1 + SRP1 GameState must serialize");
    let gs_rt = hoops_core::state::GameState::from_canonical_le_bytes(&gs_bytes)
        .expect("valid OSH1 + SRP1 GameState must round-trip");
    assert_eq!(
        gs_rt.offball_spacing_hysteresis.as_deref(),
        Some(&valid_osh)
    );
    assert_eq!(gs_rt.screen_read_persistence, Some(valid_srp));

    let snap = EngineCheckpointSnapshotV2 {
        state: engine.state.clone(),
        prev_rolling_hash: [0xAB; 32],
        current_tick_events: Vec::new(),
        intent: None,
        player_harnesses: None,
        coach_intents: None,
        action_ledgers: None,
    };
    let snap_bytes = snap
        .try_to_canonical_le_bytes()
        .expect("valid OSH1 + SRP1 snapshot must serialize");
    let snap_rt = EngineCheckpointSnapshotV2::decode_compat(&snap_bytes)
        .expect("valid OSH1 + SRP1 snapshot must decode via decode_compat");
    assert_eq!(
        snap_rt.state.offball_spacing_hysteresis.as_deref(),
        Some(&valid_osh)
    );
    assert_eq!(snap_rt.state.screen_read_persistence, Some(valid_srp));

    // Verify partial tag prefixes b"OS" and b"SR" short-circuit V1 fallback (Case B).
    let mut clean_snap = snap.clone();
    clean_snap.state.offball_spacing_hysteresis = None;
    clean_snap.state.screen_read_persistence = None;
    let base_bytes = clean_snap.try_to_canonical_le_bytes().unwrap();
    for tag in [OFFBALL_SPACING_HYSTERESIS_TAG, SCREEN_READ_PERSISTENCE_TAG] {
        let mut truncated = base_bytes.clone();
        truncated.extend_from_slice(&tag[..2]);
        let err = EngineCheckpointSnapshotV2::decode_compat(&truncated).unwrap_err();
        assert!(
            matches!(err, DecodeError::TrailingBytes { .. }),
            "partial prefix {:?} must fail with TrailingBytes, got {:?}",
            &tag[..2],
            err
        );
    }

    // SRP1 v28 closure item #1: possession_side == None -> "srp1.possession_none"
    {
        let mut bad = engine.state.clone();
        bad.offball_spacing_hysteresis = None;
        bad.possession_side = None;
        bad.screen_read_persistence = Some(valid_srp);
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "srp1.possession_none"
            }
        );
    }

    // SRP1 side mismatch -> "srp1.side_mismatch"
    {
        let mut bad = engine.state.clone();
        bad.offball_spacing_hysteresis = None;
        bad.possession_side = Some(CommandSide::Away);
        bad.screen_read_persistence = Some(valid_srp);
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "srp1.side_mismatch"
            }
        );
    }

    // SRP1 outside LiveBall -> "srp1.game_phase"
    {
        let mut bad = engine.state.clone();
        bad.offball_spacing_hysteresis = None;
        bad.game_phase = GamePhase::GameOver;
        bad.screen_read_persistence = Some(valid_srp);
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "srp1.game_phase"
            }
        );
    }

    // SRP1 invalid hold_ticks (0 or > 20) -> "srp1.hold_ticks"
    for bad_ticks in [0u8, 21u8] {
        let mut bad = engine.state.clone();
        bad.offball_spacing_hysteresis = None;
        bad.screen_read_persistence = Some(ScreenReadPersistence {
            side: CommandSide::Home,
            hold_ticks: bad_ticks,
        });
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "srp1.hold_ticks"
            }
        );
    }

    // OSH1 invalid active_mask (0 or upper bits set) & inactive slot nonzero
    for bad_mask in [0u8, 0x21u8] {
        let mut bad = engine.state.clone();
        bad.screen_read_persistence = None;
        let mut osh = valid_osh;
        osh.active_mask = bad_mask;
        bad.offball_spacing_hysteresis = Some(Box::new(osh));
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "osh1.active_mask"
            }
        );
    }
    {
        let mut bad = engine.state.clone();
        bad.screen_read_persistence = None;
        let mut osh = valid_osh;
        osh.hold_ticks[1] = 2; // bit 1 is inactive
        bad.offball_spacing_hysteresis = Some(Box::new(osh));
        assert_eq!(
            bad.try_to_canonical_le_bytes().unwrap_err(),
            DecodeError::InvalidFieldValue {
                field: "osh1.inactive_slot_nonzero"
            }
        );
    }
}

#[test]
fn phase_fg_live_simulation_barrier_and_zero_drift() {
    use hoops_spec::ShotKinematicsConfigV1;

    // 1. Default (shot_kinematics == None): OSH1 and SRP1 stay None across 400 ticks.
    let spec_none = make_init_spec_with_ruleset(33, RuleSet::nba_default(), "h", "a", 12);
    let mut sink_none = VecSimSink::default();
    let mut eng_none = SimulationEngine::new(&spec_none, &mut sink_none).unwrap();
    for _ in 0..400 {
        eng_none.step(&mut sink_none);
        assert!(eng_none.state.offball_spacing_hysteresis.is_none());
        assert!(eng_none.state.screen_read_persistence.is_none());
    }

    // 2. Enabled (shot_kinematics == Some(default)): OSH1 fires, every tick satisfies
    //    try_to_canonical_le_bytes() & decode round-trip, and exit barrier clears outside LiveBall.
    let mut spec_skc = make_init_spec_with_ruleset(33, RuleSet::nba_default(), "h", "a", 12);
    spec_skc.shot_kinematics = Some(ShotKinematicsConfigV1::default());
    let mut sink_skc = VecSimSink::default();
    let mut eng_skc = SimulationEngine::new(&spec_skc, &mut sink_skc).unwrap();
    let mut saw_osh1 = false;
    let mut saw_deadball_clear = false;
    for _ in 0..400 {
        eng_skc.step(&mut sink_skc);
        if eng_skc.state.offball_spacing_hysteresis.is_some() {
            saw_osh1 = true;
        }
        if eng_skc.state.game_phase != GamePhase::LiveBall {
            assert!(eng_skc.state.offball_spacing_hysteresis.is_none());
            assert!(eng_skc.state.screen_read_persistence.is_none());
            saw_deadball_clear = true;
        }
        let bytes = eng_skc
            .state
            .try_to_canonical_le_bytes()
            .expect("every live tick must satisfy all extension invariants");
        let rt = hoops_core::state::GameState::from_canonical_le_bytes(&bytes)
            .expect("every live tick must round-trip cleanly");
        assert_eq!(
            rt.offball_spacing_hysteresis,
            eng_skc.state.offball_spacing_hysteresis
        );
        assert_eq!(
            rt.screen_read_persistence,
            eng_skc.state.screen_read_persistence
        );
    }
    // Emergence v2 已彻底移除 OSH1 势场迟滞补丁，此处不再断言 saw_osh1。
    let _ = saw_osh1;
    assert!(
        saw_deadball_clear,
        "expected at least one non-LiveBall tick verifying exit barrier"
    );
}

#[test]
#[ignore = "Phase H deterministic A/B diagnostic across seeds [33, 34, 35]"]
fn phase_h_ab_verification_seeds_33_34_35() {
    use hoops_spec::ShotKinematicsConfigV1;

    for seed in [33u64, 34, 35] {
        let mut results = Vec::new();
        for (label, skc) in [
            ("A_default_None", None),
            ("B_skc1_default", Some(ShotKinematicsConfigV1::default())),
        ] {
            let mut spec = make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "h", "a", 12);
            spec.shot_kinematics = skc;
            let mut sink = VecSimSink::default();
            let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
            let mut shl2_ticks = 0u32;
            let mut osh1_ticks = 0u32;
            let mut srp1_ticks = 0u32;
            for _ in 0..2400 {
                let status = eng.step(&mut sink);
                if eng.state.shot_lifecycle.takeoff_snapshot.is_some() {
                    shl2_ticks += 1;
                }
                if eng.state.offball_spacing_hysteresis.is_some() {
                    osh1_ticks += 1;
                }
                if eng.state.screen_read_persistence.is_some() {
                    srp1_ticks += 1;
                }
                if let Err(err) = eng.state.try_to_canonical_le_bytes() {
                    panic!(
                        "seed={seed} {label} tick={} failed extension invariant: {err:?}, phase={:?}, sl={:?}",
                        eng.state.sim_tick, eng.state.game_phase, eng.state.shot_lifecycle
                    );
                }
                let _ = status;
                if eng.state.game_phase == GamePhase::GameOver {
                    break;
                }
            }
            let mut fga = 0u32;
            let mut fgm = 0u32;
            let mut tpa = 0u32;
            let mut tpm = 0u32;
            for ev in &sink.events {
                match ev.payload {
                    GameRecordEventPayload::ShotReleased { shot_value, .. } => {
                        if shot_value == 3 {
                            tpa += 1;
                        }
                    }
                    GameRecordEventPayload::ShotResolved { points_awarded, .. } => {
                        fga += 1;
                        if points_awarded > 0 {
                            fgm += 1;
                        }
                        if points_awarded == 3 {
                            tpm += 1;
                        }
                    }
                    _ => {}
                }
            }
            let home_pts = eng.state.team_states[0].score_on_court;
            let away_pts = eng.state.team_states[1].score_on_court;
            println!(
                "seed={seed} {label}: score={home_pts}-{away_pts} FGM/FGA={fgm}/{fga} 3PM/3PA={tpm}/{tpa} shl2_ticks={shl2_ticks} osh1_ticks={osh1_ticks} srp1_ticks={srp1_ticks}"
            );
            if skc.is_none() {
                assert_eq!(shl2_ticks, 0);
                assert_eq!(osh1_ticks, 0);
                assert_eq!(srp1_ticks, 0);
            }
            results.push((fga, fgm, tpa, tpm, shl2_ticks, osh1_ticks, srp1_ticks));
        }
        assert!(
            results[1].4 > 0,
            "seed={seed} expected SHL2 takeoff snapshots"
        );
        assert!(results[1].5 > 0, "seed={seed} expected OSH1 ticks");
    }
}
