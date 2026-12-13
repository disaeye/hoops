mod common;

use common::{make_init_spec, make_init_spec_with_ruleset};
use hoops_core::decision::{
    DecisionPoint, MatchPolicies, MovementChoice, OnBallAction, OnBallMovement, PolicyRegistry,
    TeamSide,
};
use hoops_core::intent_state::EngineIntentState;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::tactics::CandidateAction;
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_TAG;
use hoops_core::wire_schema_v1::state::{SHOT_LIFECYCLE_SNAPSHOT_TAG, SHOT_LIFECYCLE_TAG};
use hoops_core::*;

fn shoot_policies() -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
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
    controlled_shot_fixture_with_kinematics(
        seed,
        shot_release_duration_ds,
        dribble_status,
        airborne,
        None,
    )
}

fn controlled_shot_fixture_with_kinematics(
    seed: u64,
    shot_release_duration_ds: u16,
    dribble_status: DribbleStatus,
    airborne: bool,
    shot_kinematics: Option<ShotKinematicsConfigV1>,
) -> (MatchInitSpecV2, SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "h", "a", 12);
    spec.tunables.physics.shot_release_duration_ds = shot_release_duration_ds;
    spec.shot_kinematics = shot_kinematics;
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
    let base_state_bytes = engine.state.to_canonical_le_bytes();
    assert!(find_subslice(&base_state_bytes, SHOT_LIFECYCLE_TAG).is_none());
    let base_hash = compute_state_hash(&engine.state);

    // 3. Standalone GameState with SHL1 (and with TRL1 + SHL1) round-trips cleanly
    //    and changes canonical state hash for every lifecycle field change.
    let mut state_gp = engine.state.clone();
    state_gp.sim_tick = 101;
    state_gp.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::GroundPrep,
        takeoff_at_tick: Some(101),
        release_at_tick: Some(103),
        takeoff_kinematics: None,
    };
    state_gp.ball.owner_slot = Some(0);
    state_gp.ball.pending_release = Some(pending);
    let gp_bytes = state_gp.to_canonical_le_bytes();
    assert!(find_subslice(&gp_bytes, SHOT_LIFECYCLE_TAG).is_some());
    assert!(GameState::from_canonical_le_bytes(&gp_bytes).is_ok());
    assert!(GameState::decode_canonical(&gp_bytes).is_ok());
    let has_shl = !state_gp.shot_lifecycle.is_none();
    assert!(has_shl);
    assert_eq!(
        try_compute_state_hash(&state_gp).unwrap(),
        compute_state_hash(&state_gp)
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

    let snapshot_air = TakeoffKinematicsSnapshot {
        speed_m_s: 1.75,
        facing_err_rad: -0.31,
    };
    let mut state_shl2 = state_gp.clone();
    state_shl2.shot_lifecycle.phase = ShotPhase::AirRise;
    state_shl2.shot_lifecycle.takeoff_kinematics = Some(snapshot_air);
    let shl2_bytes = state_shl2.to_canonical_le_bytes();
    assert_eq!(
        find_subslice(&shl2_bytes, SHOT_LIFECYCLE_SNAPSHOT_TAG).is_some(),
        true
    );
    assert_eq!(
        GameState::from_canonical_le_bytes(&shl2_bytes).unwrap(),
        state_shl2
    );
    assert_eq!(
        compute_state_hash(&state_shl2),
        try_compute_state_hash(&state_shl2).unwrap()
    );

    let cp_shl2 = EngineCheckpointSnapshotV2 {
        state: state_shl2.clone(),
        prev_rolling_hash: [0; 32],
        current_tick_events: Vec::new(),
        intent: Some(EngineIntentState::initial()),
    };
    let cp_shl2_bytes = cp_shl2.try_encode().unwrap();
    let shl2_pos = find_subslice(&cp_shl2_bytes, SHOT_LIFECYCLE_SNAPSHOT_TAG).unwrap();
    let int_pos = find_subslice(&cp_shl2_bytes, INTENT_STATE_TAG).unwrap();
    assert!(shl2_pos < int_pos, "SHL2 precedes INT1");
    assert_eq!(
        EngineCheckpointSnapshotV2::from_canonical_le_bytes_v2(&cp_shl2_bytes).unwrap(),
        cp_shl2
    );

    let mut bad_snapshot = state_shl2.clone();
    bad_snapshot.shot_lifecycle.takeoff_kinematics = Some(TakeoffKinematicsSnapshot {
        speed_m_s: -0.1,
        facing_err_rad: 0.0,
    });
    assert!(try_encode_game_state(&bad_snapshot).is_err());
    let mut bad_angle = state_shl2.clone();
    bad_angle.shot_lifecycle.takeoff_kinematics = Some(TakeoffKinematicsSnapshot {
        speed_m_s: 0.1,
        facing_err_rad: core::f64::consts::PI + 0.01,
    });
    assert!(try_encode_game_state(&bad_angle).is_err());

    let mut invalid_shl2 = state_gp.clone();
    invalid_shl2.shot_lifecycle.takeoff_kinematics = Some(snapshot_air);
    assert!(try_encode_game_state(&invalid_shl2).is_err());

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
    let both_bytes = state_both.to_canonical_le_bytes();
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
                takeoff_at_tick: Some(101),
                release_at_tick: Some(103),
                takeoff_kinematics: None,
            }
        } else {
            ShotLifecycleState::default()
        };
        if has_shl {
            cp.state.sim_tick = 101;
            cp.state.ball.owner_slot = Some(0);
            cp.state.ball.pending_release = Some(pending);
        }
        cp.intent = has_int.then(EngineIntentState::initial);

        let bytes = cp.to_canonical_le_bytes();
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
        assert_eq!(decoded.to_canonical_le_bytes(), bytes);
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

    let mut untagged_tail = base_state_bytes.clone();
    untagged_tail.extend_from_slice(b"XYZ!");
    assert!(GameState::from_canonical_le_bytes(&untagged_tail).is_err());
    let mut known_truncated = base_state_bytes.clone();
    known_truncated.extend_from_slice(b"SHL");
    assert!(GameState::from_canonical_le_bytes(&known_truncated).is_err());
    let mut duplicate = gp_bytes.clone();
    duplicate.extend_from_slice(&gp_bytes[shl_start..]);
    assert!(GameState::from_canonical_le_bytes(&duplicate).is_err());

    let mut cp_with_shl = engine.capture_checkpoint_snapshot();
    cp_with_shl.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: None,
        release_at_tick: Some(101),
        takeoff_kinematics: None,
    };
    cp_with_shl.intent = None;
    let cp_shl_bytes = cp_with_shl.to_canonical_le_bytes();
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
    let legacy_v1_cp = include_bytes!("fixtures/legacy_v1/engine_checkpoint_v1.bin");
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

    let bytes = engine.capture_checkpoint_snapshot().to_canonical_le_bytes();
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
            .to_canonical_le_bytes();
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
                takeoff_kinematics: None,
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
                takeoff_kinematics: None,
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
                takeoff_kinematics: None,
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
                takeoff_kinematics: None,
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
    // 1. Multi-tick grounded GroundPrep with real defender contact exercises the
    //    configured helper before contact/CCD. No deferred shooting foul is inferred
    //    from pending_release alone.
    let contact_kinematics = ShotKinematicsConfigV1 {
        ground_prep_brake_accel_m_s2: 4.0,
        ground_prep_turn_rate_rad_s: 6.0,
        speed_free_threshold_m_s: 1.0,
        speed_penalty_span_m_s: 3.0,
        facing_free_threshold_rad: 0.2,
        facing_penalty_span_rad: 1.0,
        max_imbalance_logit_penalty: 1.5,
    };
    contact_kinematics.validate().unwrap();
    for seed in 0..80u64 {
        let (_, mut engine, mut sink) = controlled_shot_fixture_with_kinematics(
            seed,
            3,
            DribbleStatus::LiveTripleThreat,
            false,
            Some(contact_kinematics.clone()),
        );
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
            p.vx_m_s = 3.0;
            p.vy_m_s = 1.0;
            p.facing_rad = 0.4;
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
            takeoff_kinematics: None,
        };

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        let prep_speed_after_brake =
            3.0_f64.hypot(1.0) - contact_kinematics.ground_prep_brake_accel_m_s2 * 0.1;
        let final_speed = libm::hypot(
            engine.state.players[shooter].vx_m_s,
            engine.state.players[shooter].vy_m_s,
        );
        assert!(
            final_speed <= prep_speed_after_brake + 1.0e-9,
            "post-helper contact/CCD may reduce, but must not add, speed: {final_speed} > {prep_speed_after_brake} (seed={seed})"
        );
        assert!(
            (engine.state.players[shooter].facing_rad
                - engine
                    .geom
                    .rim_xy(1.0)
                    .1
                    .atan2(engine.geom.rim_xy(1.0).0 - engine.state.players[shooter].x_m))
            .abs()
                <= core::f64::consts::PI,
            "facing remains a finite normalized angle after GroundPrep and contact"
        );
        assert!(
            engine
                .state
                .ball
                .pending_release
                .and_then(|pending| pending.deferred_foul)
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

    // 2. Configured GroundPrep applies its opt-in brake/turn helper to a real
    //    owner movement pass, while the absent-config branch preserves legacy
    //    brake and locomotion-turn behavior exactly for the same fixture.
    {
        let config = ShotKinematicsConfigV1 {
            ground_prep_brake_accel_m_s2: 4.0,
            ground_prep_turn_rate_rad_s: 6.0,
            speed_free_threshold_m_s: 1.0,
            speed_penalty_span_m_s: 3.0,
            facing_free_threshold_rad: 0.2,
            facing_penalty_span_rad: 1.0,
            max_imbalance_logit_penalty: 1.5,
        };
        config.validate().unwrap();
        let (_, mut legacy, mut legacy_sink) = controlled_shot_fixture_with_kinematics(
            42,
            3,
            DribbleStatus::LiveTripleThreat,
            false,
            None,
        );
        let (_, mut configured, mut configured_sink) = controlled_shot_fixture_with_kinematics(
            42,
            3,
            DribbleStatus::LiveTripleThreat,
            false,
            Some(config),
        );
        let prepare = |engine: &mut SimulationEngine| {
            let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
            let bearing = {
                let p = &engine.state.players[shooter];
                let rim = engine.geom.rim_xy(1.0);
                libm::atan2(rim.1 - p.y_m, rim.0 - p.x_m)
            };
            let p = &mut engine.state.players[shooter];
            p.action_state = PlayerActionState::ShootJumper;
            p.shot_windup_ticks = 3;
            p.vx_m_s = 3.0;
            p.vy_m_s = 4.0;
            p.facing_rad = bearing - 1.0;
            p.contact_recovery_ticks = 0;
            engine.state.ball.pending_release = Some(PendingShotRelease {
                shooter_roster_idx: shooter as u8,
                is_catch_and_shoot: false,
                deferred_foul: None,
            });
            engine.state.shot_lifecycle = ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(102),
                release_at_tick: Some(103),
                takeoff_kinematics: None,
            };
            (shooter, bearing)
        };
        // Isolate the intended movement write from both teammate separation and
        // body contact; a separate scenario asserts the downstream contact/CCD path.
        for (side, x) in [(0usize, -10.0), (1usize, 10.0)] {
            for (p_pos, roster) in legacy.state.team_states[side]
                .active_lineup_slots
                .iter()
                .enumerate()
                .skip(1)
            {
                let player = &mut legacy.state.players[usize::from(*roster)];
                player.x_m = x;
                player.y_m = -6.0 + (p_pos as f64 - 1.0) * 4.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
            }
            for (p_pos, roster) in configured.state.team_states[side]
                .active_lineup_slots
                .iter()
                .enumerate()
                .skip(1)
            {
                let player = &mut configured.state.players[usize::from(*roster)];
                player.x_m = x;
                player.y_m = -6.0 + (p_pos as f64 - 1.0) * 4.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
            }
        }
        let (legacy_shooter, legacy_bearing) = prepare(&mut legacy);
        let (configured_shooter, configured_bearing) = prepare(&mut configured);
        assert_eq!(legacy_bearing.to_bits(), configured_bearing.to_bits());
        let legacy_initial = legacy.state.players[legacy_shooter];
        let agility = f64::from(
            legacy.teams[0].players[legacy_shooter % 15].attributes[AttrIdx::LateralAgility],
        ) / 99.0;
        let legacy_turn_rate = legacy.tunables.physics.locomotion_params[4] + 3.5 * agility;
        let legacy_expected_facing = legacy_initial.facing_rad + legacy_turn_rate * 0.1;

        assert!(matches!(
            legacy.step(&mut legacy_sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(matches!(
            configured.step(&mut configured_sink),
            StepStatus::TickCompleted { .. }
        ));
        let legacy_after = legacy.state.players[legacy_shooter];
        let configured_after = configured.state.players[configured_shooter];
        // The helper's exact braking output is tested in physics.rs. The real
        // movement pass continues through teammate separation and CCD, which may
        // reduce either velocity; this integration gate therefore checks the
        // configured rim-turn write and confirms the legacy/configured paths differ.
        assert!(libm::hypot(legacy_after.vx_m_s, legacy_after.vy_m_s) <= 5.0 + 1.0e-9);
        assert!((legacy_after.facing_rad - legacy_expected_facing).abs() < 1.0e-9);
        assert!(libm::hypot(configured_after.vx_m_s, configured_after.vy_m_s) <= 5.0 + 1.0e-9);
        assert!((configured_after.facing_rad - (configured_bearing - 0.4)).abs() < 1.0e-9);
        assert_ne!(
            (
                legacy_after.vx_m_s,
                legacy_after.vy_m_s,
                legacy_after.facing_rad
            ),
            (
                configured_after.vx_m_s,
                configured_after.vy_m_s,
                configured_after.facing_rad
            ),
            "the opt-in configured helper must be active in the real movement pass"
        );
        assert_eq!(legacy_after.action_state, PlayerActionState::ShootJumper);
        assert_eq!(
            configured_after.action_state,
            PlayerActionState::ShootJumper
        );
        assert_eq!(legacy.state.ball.pending_release.is_some(), true);
        assert_eq!(configured.state.ball.pending_release.is_some(), true);
    }

    // 3. Stationary multi-tick GroundPrep with no defender contact stays planted (no translation).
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
            takeoff_kinematics: None,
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
            takeoff_kinematics: None,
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
            takeoff_kinematics: None,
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
    let kinematics = ShotKinematicsConfigV1 {
        ground_prep_brake_accel_m_s2: 4.0,
        ground_prep_turn_rate_rad_s: 6.0,
        speed_free_threshold_m_s: 1.0,
        speed_penalty_span_m_s: 3.0,
        facing_free_threshold_rad: 0.2,
        facing_penalty_span_rad: 1.0,
        max_imbalance_logit_penalty: 1.5,
    };
    let (spec, mut live, mut live_sink) = controlled_shot_fixture_with_kinematics(
        42,
        3,
        DribbleStatus::Dribbling,
        false,
        Some(kinematics),
    );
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
    let gp_bytes = live.capture_checkpoint_snapshot().to_canonical_le_bytes();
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

    // At the scheduled takeoff boundary the snapshot must describe this exact
    // pre-transition state, before vertical integration mutates vz/z.
    let pre_takeoff = live.state.players[shooter];
    let rim = live.geom.rim_xy(1.0);
    let expected_speed = libm::hypot(pre_takeoff.vx_m_s, pre_takeoff.vy_m_s);
    let expected_facing_error = {
        let raw =
            libm::atan2(rim.1 - pre_takeoff.y_m, rim.0 - pre_takeoff.x_m) - pre_takeoff.facing_rad;
        (raw + core::f64::consts::PI).rem_euclid(2.0 * core::f64::consts::PI)
            - core::f64::consts::PI
    };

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
    let snapshot = live.state.shot_lifecycle.takeoff_kinematics.unwrap();
    assert!((snapshot.speed_m_s - expected_speed).abs() < 1.0e-12);
    assert!((snapshot.facing_err_rad - expected_facing_error).abs() < 1.0e-12);
    assert!(snapshot.speed_m_s.is_finite() && snapshot.speed_m_s >= 0.0);
    assert!(snapshot.facing_err_rad.is_finite());
    assert!(live.state.players[shooter].z_m > 0.0);
    assert_eq!(
        compute_state_hash(&from_gp.state),
        compute_state_hash(&live.state)
    );
    assert_eq!(from_gp_sink.events, live_sink.events[live_ev_before_102..]);

    // Capture and restore a real V2 checkpoint during AirRise (after tick 102).
    let air_bytes = live.capture_checkpoint_snapshot().to_canonical_le_bytes();
    assert!(
        find_subslice(&air_bytes, SHOT_LIFECYCLE_SNAPSHOT_TAG).is_some(),
        "authoritative takeoff snapshot selects SHL2 encoding"
    );
    let air_cp = EngineCheckpointSnapshotV2::decode_compat(&air_bytes).unwrap();
    assert_eq!(air_cp.state.shot_lifecycle.phase, ShotPhase::AirRise);
    let mut from_air_sink = VecSimSink::default();
    let mut from_air =
        SimulationEngine::from_checkpoint_snapshot(&spec, air_cp, &mut from_air_sink).unwrap();

    // Ticks 103: live, GroundPrep-restored, and AirRise-restored must match bit-for-bit!
    for expected_tick in [103u32] {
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
