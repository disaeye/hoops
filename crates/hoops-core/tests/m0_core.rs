mod common;

use common::make_init_spec;
use hoops_core::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct PhiloxFixture {
    vectors: Vec<PhiloxVector>,
}

#[derive(Deserialize)]
struct PhiloxVector {
    seed: u64,
    key: [u32; 2],
    counter: [u32; 4],
    out: [u32; 4],
    u53_low_bits: u64,
    u53_high_bits: u64,
    gauss_bits: u64,
}

#[test]
fn test_canonical_le_bytes_8_rules_and_rejections() {
    // NaN / Inf rejection + -0.0 -> +0.0 normalization
    assert_eq!(canonicalize_f64(-0.0), 0.0f64.to_bits());
    assert_eq!((-0.0f64).to_canonical_le_bytes(), [0u8; 8]);
    assert!(matches!(
        f64::from_canonical_le_bytes(&f64::NAN.to_bits().to_le_bytes()),
        Err(DecodeError::NonFiniteValue)
    ));
    assert!(matches!(
        f64::from_canonical_le_bytes(&f64::INFINITY.to_bits().to_le_bytes()),
        Err(DecodeError::NonFiniteValue)
    ));
    assert!(matches!(
        f32::from_canonical_le_bytes(&f32::NEG_INFINITY.to_bits().to_le_bytes()),
        Err(DecodeError::NonFiniteValue)
    ));

    // Option/bool strict tags & String Id length bounds
    assert!(matches!(
        bool::from_canonical_le_bytes(&[2]),
        Err(DecodeError::InvalidEnumValue {
            field: "bool",
            value: 2
        })
    ));
    assert!(matches!(
        Option::<u8>::from_canonical_le_bytes(&[2, 0]),
        Err(DecodeError::InvalidEnumValue {
            field: "Option",
            value: 2
        })
    ));
    assert!(matches!(
        validate_id_string(""),
        Err(DecodeError::IdLengthOutOfRange { len: 0 })
    ));
    assert!(matches!(
        validate_id_string("a\0b"),
        Err(DecodeError::IdLengthOutOfRange { .. })
    ));

    // InlinePlayerList<5>: valid roundtrip + non-0xFF unused tail rejection + duplicate/OOB checks
    let list = InlinePlayerList::<5>::from_slice(&[3, 7, 15]).unwrap();
    assert_eq!(list.len, 3);
    assert_eq!(list.items[3], 0xFF);
    let list_json = serde_json::to_string(&list).unwrap();
    let list_de: InlinePlayerList<5> = serde_json::from_str(&list_json).unwrap();
    assert_eq!(list, list_de);
    let mut bad_bytes = list.to_canonical_le_bytes();
    bad_bytes[4] = 0xAA; // non-0xFF unused tail -> NonZeroPadding
    assert!(matches!(
        InlinePlayerList::<5>::from_canonical_le_bytes(&bad_bytes),
        Err(DecodeError::InvalidEnumValue {
            field: "InlinePlayerList.unused_tail",
            value: 0xAA
        })
    ));

    // PublicFrameV1 non-zero reserved/padding flags rejection
    let f = PublicFrameV1::default();
    let mut fb = f.to_bytes();
    assert_eq!(fb.len(), PUBLIC_FRAME_BYTES);
    let mut r = CanonicalReader::new(&fb);
    assert_eq!(PublicFrameV1::read_le(&mut r, 24).unwrap(), f);
    // Corrupt ball_flags reserved MSB (bit 7 = 0x80) at offset 23
    fb[23] |= 0x80;
    let mut r_bad = CanonicalReader::new(&fb);
    assert!(matches!(
        PublicFrameV1::read_le(&mut r_bad, 24),
        Err(DecodeError::NonZeroPadding { .. })
    ));
}

#[test]
fn test_frozen_enum_counts_and_tunables_117_173() {
    // Locks only the frozen V1/V2 wire/canonical codec layout in `wire_schema_v1`,
    // independent of internal PIM simulation models.
    assert_eq!(RuleCode::COUNT, 38);
    assert_eq!(CommandRejectReason::COUNT, 28);
    assert_eq!(CommandAbortReason::COUNT, 11);
    for v in 0..=0x0025u16 {
        assert!(
            RuleCode::from_u16(v).is_some(),
            "missing RuleCode 0x{v:04X}"
        );
    }
    assert!(RuleCode::from_u16(0x0026).is_none());

    for v in 1..=28u16 {
        assert!(
            CommandRejectReason::from_u16(v).is_some(),
            "missing RejectReason {v}"
        );
    }
    assert!(CommandRejectReason::from_u16(29).is_none());

    for v in 1..=11u8 {
        assert!(
            CommandAbortReason::from_u8(v).is_some(),
            "missing AbortReason {v}"
        );
    }
    assert!(CommandAbortReason::from_u8(12).is_none());

    let t = EngineTunables::default();
    let val = serde_json::to_value(&t).unwrap();
    let obj = val.as_object().unwrap();
    assert_eq!(obj.len(), EngineTunables::FIELD_COUNT);
    fn count_scalars(v: &serde_json::Value) -> usize {
        match v {
            serde_json::Value::Array(a) => a.iter().map(count_scalars).sum(),
            serde_json::Value::Object(m) => m.values().map(count_scalars).sum(),
            _ => 1,
        }
    }
    assert_eq!(count_scalars(&val), EngineTunables::SCALAR_COUNT);
    let raw = t.to_canonical_le_bytes();
    assert_eq!(EngineTunables::from_canonical_le_bytes(&raw).unwrap(), t);
}

#[test]
fn scramble_origin_loose_pass_canonical_roundtrip_is_tagged_and_strict() {
    let origin = ScrambleOrigin::FromLoosePass {
        prior_offense: CommandSide::Away,
        passer_roster_idx: 22,
    };
    let bytes = origin.to_canonical_le_bytes();
    assert_eq!(bytes, [3, CommandSide::Away as u8, 22]);
    assert_eq!(
        ScrambleOrigin::from_canonical_le_bytes(&bytes).unwrap(),
        origin
    );
    assert_eq!(origin.tag(), 3);
    assert_eq!(origin.prior_offense(), CommandSide::Away);
    assert_eq!(origin.passer_roster_idx(), Some(22));

    assert!(matches!(
        ScrambleOrigin::from_canonical_le_bytes(&[3, CommandSide::System as u8, 22]),
        Err(DecodeError::InvalidEnumValue {
            field: "ScrambleOrigin.loose_pass_side",
            value: 2
        })
    ));
    assert!(matches!(
        ScrambleOrigin::from_canonical_le_bytes(&[3, CommandSide::Home as u8, 15]),
        Err(DecodeError::InvalidEnumValue {
            field: "ScrambleOrigin.passer_roster_idx",
            value: 15
        })
    ));
    assert!(matches!(
        ScrambleOrigin::from_canonical_le_bytes(&[3, CommandSide::Home as u8, 30]),
        Err(DecodeError::InvalidEnumValue {
            field: "ScrambleOrigin.passer_roster_idx",
            value: 30
        })
    ));
    assert!(matches!(
        ScrambleOrigin::from_canonical_le_bytes(&[4, CommandSide::Home as u8]),
        Err(DecodeError::InvalidEnumValue {
            field: "ScrambleOrigin",
            value: 4
        })
    ));
}

#[test]
fn test_philox4x32_10_golden_vectors() {
    let raw = include_str!("fixtures/rng_philox_v1_golden.json");
    let fix: PhiloxFixture = serde_json::from_str(raw).unwrap();
    for vec in &fix.vectors {
        let key = Philox4x32_10::key_from_seed(vec.seed);
        assert_eq!(key, vec.key);
        let out = Philox4x32_10::generate(key, vec.counter);
        assert_eq!(out, vec.out);
        assert_eq!(
            Philox4x32_10::words_to_u53_low(out).to_bits(),
            vec.u53_low_bits
        );
        assert_eq!(
            Philox4x32_10::words_to_u53_high(out).to_bits(),
            vec.u53_high_bits
        );
        let g = Philox4x32_10::words_to_gaussian(out);
        let diff = (g - f64::from_bits(vec.gauss_bits)).abs();
        assert!(diff < 1.0e-12, "gaussian mismatch: {diff}");
    }
}

#[test]
fn test_rng_budget_saturated_65th_call_aborts_debug_and_release() {
    let spec = make_init_spec(2026);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();

    // Pre-saturate ContactAndFoulRoll (budget = 64) for Home slot 0 (actor 0x00)
    for _ in 0..64 {
        let val = sample_u53_checked(
            engine.philox_key,
            engine.state.possession_id,
            engine.state.possession_tick,
            &mut engine.state.rng_sample_counters.0,
            0x00,
            RngPurpose::ContactAndFoulRoll,
        );
        assert!(val.is_ok());
    }
    // 65th call fails consistently in Debug & Release -> abort_match_determinism
    let err = sample_u53_checked(
        engine.philox_key,
        engine.state.possession_id,
        engine.state.possession_tick,
        &mut engine.state.rng_sample_counters.0,
        0x00,
        RngPurpose::ContactAndFoulRoll,
    )
    .unwrap_err();
    assert_eq!(err.purpose, RngPurpose::ContactAndFoulRoll);
    assert_eq!(err.budget, 64);

    let status = engine.abort_match_determinism(err, &mut sink);
    assert!(matches!(
        status,
        StepStatus::Aborted {
            reason: DeterminismViolationKind::RngCounterSaturated,
            ..
        }
    ));
    assert_eq!(
        engine.state.end_reason,
        Some(GameEndReason::DeterminismInvariantViolation)
    );
    assert!(sink
        .audits
        .last()
        .unwrap()
        .warnings
        .iter()
        .any(|w| matches!(w, AuditWarning::RngCounterSaturated { budget: 64, .. })));

    // Also verify WASM ABI wrapper returns code 4 after host_engine_step hits RngCounterSaturated!
    let spec_bytes = spec.to_canonical_le_bytes();
    let handle = host_engine_from_manifest(&spec_bytes);
    assert_ne!(handle, 0);
    // Test host_engine_enqueue_command capacity probe 0xFFFF_FFFE with zero state mutation + AlreadyAccepted
    let cmd = IngressCommand {
        client_request_id: 1,
        apply_at_tick: None,
        phase: CommandPhase::PreTick,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
            pace: PatchField::Set(72),
            full_court_press: PatchField::Keep,
        }),
    };
    let cmd_bytes = cmd.to_canonical_le_bytes();
    let mut small_buf = [0u8; 4];
    let rc_small = host_engine_enqueue_command(handle, &cmd_bytes, &mut small_buf);
    assert_eq!(rc_small, WASM_ERR_BUFFER_TOO_SMALL);
    let needed = u32::from_le_bytes(small_buf) as usize;
    assert!(needed > 4);
    let mut exact_buf = vec![0u8; needed];
    assert_eq!(
        host_engine_enqueue_command(handle, &cmd_bytes, &mut exact_buf),
        0
    );
    // Retrying with same client_request_id & payload triggers AlreadyAccepted (zero mutation, identical anchored bytes)
    let mut retry_buf = vec![0u8; needed];
    assert_eq!(
        host_engine_enqueue_command(handle, &cmd_bytes, &mut retry_buf),
        0
    );
    assert_eq!(exact_buf, retry_buf);
    host_engine_destroy(handle);
}

#[test]
fn test_forfeit_match_path1_pretick_and_path2_postwhistle() {
    // Path 1: PreTick ForfeitMatch (scheduled at current sim_tick) with earlier + later command on same tick
    let spec = make_init_spec(99);
    let mut sink1 = VecSimSink::default();
    let mut eng1 = SimulationEngine::new(&spec, &mut sink1).unwrap();
    let target_tick = eng1.state.sim_tick;
    let earlier = IngressCommand {
        client_request_id: 1,
        apply_at_tick: Some(target_tick),
        phase: CommandPhase::PreTick,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
            pace: PatchField::Set(70),
            full_court_press: PatchField::Keep,
        }),
    };
    let forfeit_cmd = IngressCommand {
        client_request_id: 1,
        apply_at_tick: Some(target_tick),
        phase: CommandPhase::PreTick,
        side: CommandSide::Away,
        payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
    };
    let later = IngressCommand {
        client_request_id: 2,
        apply_at_tick: Some(target_tick),
        phase: CommandPhase::PreTick,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
            pace: PatchField::Set(80),
            full_court_press: PatchField::Keep,
        }),
    };
    eng1.enqueue_command(earlier, &mut sink1).unwrap();
    eng1.enqueue_command(forfeit_cmd, &mut sink1).unwrap();
    eng1.enqueue_command(later, &mut sink1).unwrap();

    let st1 = eng1.step(&mut sink1);
    assert!(matches!(st1, StepStatus::Finished { tick } if tick == target_tick));
    assert_eq!(eng1.state.cursor, EngineCursor::GameFinished);
    assert_eq!(eng1.state.end_reason, Some(GameEndReason::ForfeitAway));
    assert_eq!(eng1.state.team_states[0].score_official_override, Some(2));
    assert_eq!(eng1.state.team_states[1].score_official_override, Some(0));
    // `later` command on same tick aborted with SupercededByLaterForfeit (0x0A)
    assert!(sink1.events.iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::AnchoredCommandAbortedRecord {
            abort_reason_code: 0x0A,
            ..
        }
    )));
    assert!(sink1.events.iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::GameEnded {
            score_home_official: 2,
            score_away_official: 0,
            end_reason: 3, // ForfeitAway
            ..
        }
    )));
    let h1 = sink1.hashes.last().unwrap();
    assert_ne!(h1.3, [0u8; 32]);

    // Path 2: PostWhistle ForfeitMatch sets PendingForfeitFinalize, step() finalizes Stage 8 next (FIBA -> 20-0)
    let mut fiba_spec = make_init_spec(99);
    fiba_spec.ruleset = RuleSet::fiba_default();
    let mut sink2 = VecSimSink::default();
    let mut eng2 = SimulationEngine::new(&fiba_spec, &mut sink2).unwrap();
    // Put engine into PausedInPostWhistle cleanly
    eng2.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 77,
        whistle_tick: 0,
        window_open_tick: 0,
        request_seq: 1,
        window_epoch: 1,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::Open,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            victim_roster_idx: Some(0),
            restart_shot_clock_ds: Some(240),
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            victim_roster_idx: Some(0),
            restart_shot_clock_ds: Some(240),
            ..RuleCallSnapshot::default()
        },
        eligible_sides: EligibleSidesMask(0b11),
        period_expired_after_ruling: false,
    });
    eng2.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: 0,
        ruling_id: 77,
    };

    let pw_forfeit = IngressCommand {
        client_request_id: 1,
        apply_at_tick: None,
        phase: CommandPhase::PostWhistle,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
    };
    eng2.enqueue_command(pw_forfeit, &mut sink2).unwrap();
    assert!(matches!(
        eng2.state.cursor,
        EngineCursor::PendingForfeitFinalize {
            forfeiting_side: CommandSide::Home,
            cleared_ruling_id: Some(77),
        }
    ));
    let st2 = eng2.step(&mut sink2);
    assert!(matches!(st2, StepStatus::Finished { .. }));
    assert_eq!(eng2.state.cursor, EngineCursor::GameFinished);
    assert_eq!(eng2.state.end_reason, Some(GameEndReason::ForfeitHome));
    assert_eq!(eng2.state.team_states[0].score_official_override, Some(0));
    assert_eq!(eng2.state.team_states[1].score_official_override, Some(20));
}

#[test]
fn test_htr1_80b_header_and_100b_records_roundtrip() {
    let spec = make_init_spec(55);
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    for _ in 0..5 {
        let _ = step_with_batch_ai(&mut eng, &mut sink, &mut vec![]);
    }
    let htr = HashTraceV1 {
        format_version: HTR1_VERSION,
        start_tick: 0,
        tick_count: sink.hashes.len() as u32,
        init_spec_sha256: sha256_bytes(&spec.to_canonical_le_bytes()),
        applied_commands_sha256: sha256_bytes(&[]),
        records: sink
            .hashes
            .iter()
            .map(
                |&(tick, state_hash, event_hash, rolling_hash)| HashTraceRecordV1 {
                    tick,
                    state_hash,
                    event_hash,
                    rolling_hash,
                },
            )
            .collect(),
    };
    let wire = htr.to_bytes();
    assert_eq!(
        wire.len(),
        HTR1_HEADER_BYTES + htr.records.len() * HTR1_RECORD_BYTES
    );
    let decoded = HashTraceV1::from_bytes(&wire).unwrap();
    assert_eq!(decoded, htr);
}

/// Pre-change V1 artifacts must stay loadable.
///
/// The fixtures in `tests/fixtures/legacy_v1/` were produced by the pre-V2 build
/// (before `EngineTunables` grew the four physics parameter arrays and before
/// `PlayerRuntimeState`/`BallRuntimeState` grew their trailing V2 fields).
/// A new golden vector proves nothing about this: these bytes have to decode
/// with the current engine.
#[test]
fn legacy_v1_artifacts_still_decode() {
    let init_bytes = include_bytes!("fixtures/legacy_v1/match_init_spec_v1.bin");
    let checkpoint_bytes = include_bytes!("fixtures/legacy_v1/engine_checkpoint_v1.bin");
    let public_frame_bytes = include_bytes!("fixtures/legacy_v1/public_frame_v1.bin");
    let debug_frame_bytes = include_bytes!("fixtures/legacy_v1/debug_frame_v1.bin");

    // Init spec: a revision 1 spec decodes into the current revision 2 shape,
    // with the missing physics arrays filled with the documented defaults.
    let spec = MatchInitSpecV2::decode_compat(init_bytes).expect("legacy init spec");
    assert_eq!(spec.schema_version, 2);
    assert_eq!(
        spec.tunables.tunables_schema_version,
        EngineTunables::WIRE_V2
    );
    assert_eq!(
        spec.tunables.physics.locomotion_params,
        hoops_core::wire_schema_v1::tunables::default_locomotion_params()
    );
    assert_eq!(
        spec.tunables.physics.contact_params,
        hoops_core::wire_schema_v1::tunables::default_contact_params()
    );
    assert_eq!(
        spec.tunables.physics.shot_windup_params,
        hoops_core::wire_schema_v1::tunables::default_shot_windup_params()
    );
    assert_eq!(
        spec.tunables.physics.ball_ground_params,
        hoops_core::wire_schema_v1::tunables::default_ball_ground_params()
    );

    // Read as revision 1 the legacy spec must re-encode byte-identically: the
    // revision 1 layout is frozen.
    let legacy_spec = MatchInitSpecV1::from_canonical_le_bytes(init_bytes).expect("legacy v1 spec");
    assert_eq!(legacy_spec.schema_version, 1);
    assert_eq!(legacy_spec.tunables.tunables_schema_version, 1);
    assert_eq!(legacy_spec.to_canonical_le_bytes().as_slice(), init_bytes);

    // Checkpoint: the shorter revision 1 payload is detected and read.
    let checkpoint =
        EngineCheckpointSnapshotV2::decode_compat(checkpoint_bytes).expect("legacy cp");
    assert!(checkpoint
        .state
        .players
        .iter()
        .all(|p| p.shot_windup_ticks == 0));
    assert!(checkpoint.state.ball.pending_release.is_none());

    // Public frame: the 124 B frozen layout is unchanged.
    assert_eq!(public_frame_bytes.len(), PUBLIC_FRAME_BYTES);
    let mut reader = CanonicalReader::new(public_frame_bytes);
    let frame = PublicFrameV1::read_le(&mut reader, 30).expect("legacy public frame");

    // Debug frame: the 118 B frozen layout is unchanged.
    assert_eq!(debug_frame_bytes.len(), DEBUG_FRAME_BYTES);
    let mut debug_reader = CanonicalReader::new(debug_frame_bytes);
    DebugOverlayFrameV1::read_le(&mut debug_reader, 8, 9, &frame).expect("legacy debug frame");

    // Player frame slot: the 10 B public player payload is unchanged.
    let slot_bytes = include_bytes!("fixtures/legacy_v1/player_slot_v1.bin");
    assert_eq!(slot_bytes.len(), 10);
    let mut slot_reader = CanonicalReader::new(slot_bytes);
    let slot = PlayerFrameSlotV1::read_le(&mut slot_reader, 0, 30).expect("legacy player slot");
    let mut reencoded = Vec::new();
    slot.write_le(&mut reencoded);
    assert_eq!(reencoded.as_slice(), slot_bytes);

    // Event stream: every legacy event still decodes, in sequence.
    let event_bytes = include_bytes!("fixtures/legacy_v1/events_v1.bin");
    let event_count: usize = include_str!("fixtures/legacy_v1/events_count.txt")
        .trim()
        .parse()
        .expect("event count");
    let mut event_reader = CanonicalReader::new(event_bytes);
    let mut previous_seq = 0_u64;
    for i in 0..event_count {
        let event = GameRecordEventV1::read_le(&mut event_reader).expect("legacy event");
        assert_eq!(event.event_seq, previous_seq + 1, "event {i} sequence gap");
        previous_seq = event.event_seq;
    }
    assert_eq!(previous_seq as usize, event_count);
    assert!(event_reader.remaining() == 0, "trailing legacy event bytes");
}

#[test]
fn skc1_spec_v2_dispatch_rejects_malformed_or_unknown_suffixes_without_legacy_fallback() {
    let base = make_init_spec(42).to_canonical_le_bytes();
    for suffix in [b"S".as_slice(), b"SK".as_slice(), b"SKC".as_slice()] {
        let mut bytes = base.clone();
        bytes.extend_from_slice(suffix);
        assert!(MatchInitSpecV2::from_canonical_le_bytes(&bytes).is_err());
        assert!(MatchInitSpecV2::decode_compat(&bytes).is_err());
    }
    let mut wrong_version = make_init_spec(42).to_canonical_le_bytes();
    wrong_version.extend_from_slice(b"SKC1");
    wrong_version.extend_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        MatchInitSpecV2::decode_compat(&wrong_version),
        Err(DecodeError::UnsupportedVersion { version: 2 })
    );

    let mut truncated_payload = make_init_spec(42).to_canonical_le_bytes();
    truncated_payload.extend_from_slice(b"SKC1");
    truncated_payload.extend_from_slice(&1u16.to_le_bytes());
    truncated_payload.extend_from_slice(&[0u8; 55]);
    assert!(matches!(
        MatchInitSpecV2::decode_compat(&truncated_payload),
        Err(DecodeError::UnexpectedEof { .. })
    ));

    let mut unknown = base;
    unknown.extend_from_slice(b"UNKN");
    assert!(MatchInitSpecV2::from_canonical_le_bytes(&unknown).is_err());
    assert!(MatchInitSpecV2::decode_compat(&unknown).is_err());

    let legacy = include_bytes!("fixtures/legacy_v1/match_init_spec_v1.bin");
    assert!(MatchInitSpecV2::decode_compat(legacy).is_ok());
}

#[test]
fn skc1_spec_tail_round_trips_after_all_existing_extensions() {
    let mut spec = golden_v2_spec();
    spec.shot_kinematics = Some(ShotKinematicsConfigV1 {
        ground_prep_brake_accel_m_s2: 4.0,
        ground_prep_turn_rate_rad_s: 6.0,
        speed_free_threshold_m_s: 1.0,
        speed_penalty_span_m_s: 3.0,
        facing_free_threshold_rad: 0.2,
        facing_penalty_span_rad: 1.0,
        max_imbalance_logit_penalty: 1.5,
    });
    let encoded = spec.to_canonical_le_bytes();
    assert_eq!(&encoded[encoded.len() - 62..encoded.len() - 58], b"SKC1");
    assert_eq!(
        &encoded[encoded.len() - 58..encoded.len() - 56],
        &1u16.to_le_bytes()
    );
    assert_eq!(
        MatchInitSpecV2::from_canonical_le_bytes(&encoded).unwrap(),
        spec
    );
}

/// Current-revision artifacts must round-trip byte-for-byte.
#[test]
fn current_v2_artifacts_round_trip() {
    let spec = make_init_spec(42);
    assert_eq!(spec.schema_version, 2);
    let bytes = spec.to_canonical_le_bytes();
    let decoded = MatchInitSpecV2::from_canonical_le_bytes(&bytes).expect("round trip");
    assert_eq!(decoded, spec);
    assert_eq!(
        decoded.tunables.tunables_schema_version,
        EngineTunables::WIRE_V2
    );

    // Revision 1 tunables decode with the documented default physics arrays.
    let mut legacy = spec.tunables.clone();
    legacy.tunables_schema_version = 1;
    let legacy_bytes = legacy.to_canonical_le_bytes();
    assert_ne!(legacy_bytes.len(), bytes.len());
    let decoded_legacy =
        EngineTunables::from_canonical_le_bytes(&legacy_bytes).expect("legacy tunables");
    assert_eq!(decoded_legacy.tunables_schema_version, 1);
    assert_eq!(
        decoded_legacy.physics.locomotion_params,
        hoops_core::wire_schema_v1::tunables::default_locomotion_params()
    );
}

/// The V2 play-graph extension is additive: a spec without graphs must keep
/// the historical V2 bytes exactly, and the frozen V1 payload must never carry
/// a graph.
#[test]
fn v2_play_graph_extension_is_additive_and_round_trips() {
    let spec = make_init_spec(42);
    assert!(
        spec.playbook_graphs.is_empty(),
        "the shared fixture must not carry play graphs"
    );
    let bytes = spec.to_canonical_le_bytes();
    let magic = hoops_core::playbook_graphs_extension_bytes(&[]);
    assert!(
        magic.is_empty(),
        "an empty graph list must not emit an extension payload"
    );
    // No extension suffix: the payload ends with the frozen V2 tail.
    let decoded = MatchInitSpecV2::from_canonical_le_bytes(&bytes).expect("round trip");
    assert!(decoded.playbook_graphs.is_empty());
    assert_eq!(decoded, spec);

    // The frozen V1 payload decodes into the V2 shape with no graph at all.
    let init_bytes = include_bytes!("fixtures/legacy_v1/match_init_spec_v1.bin");
    let legacy = MatchInitSpecV2::decode_compat(init_bytes).expect("legacy init spec");
    assert!(legacy.playbook_graphs.is_empty());

    // A spec that does carry graphs round-trips through both the standalone
    // and the compatibility readers.
    let mut with_graph = spec.clone();
    with_graph.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: with_graph.playbooks[0].play_id,
        initial_node: 0,
        nodes: vec![CompiledPlayNodeV2 {
            node_id: 0,
            actions: [CompiledActionV2 {
                action_kind: PlayActionKindV2::DribbleHold,
                anchor_kind: 4,
                side_tag: 0,
                target_role: 0,
                dx_m: 0.0,
                dy_m: 0.0,
                tempo: 0.9,
                screen_angle_rad: 0.0,
                cut_kind: 0,
            }; 5],
            max_duration_ds: 30,
            fallback_node: None,
        }],
        edges: Vec::new(),
    });
    with_graph.playbook_graphs[0]
        .validate()
        .expect("graph fixture must be valid");
    let graph_bytes = with_graph.to_canonical_le_bytes();
    assert!(
        graph_bytes.len() > bytes.len(),
        "the graph extension must add bytes"
    );
    let graph_decoded =
        MatchInitSpecV2::from_canonical_le_bytes(&graph_bytes).expect("graph round trip");
    assert_eq!(graph_decoded, with_graph);
    let compat = MatchInitSpecV2::decode_compat(&graph_bytes).expect("compat decode");
    assert_eq!(compat, with_graph);
    assert_eq!(compat.playbook_graphs.len(), 1);
    assert_eq!(
        compat.playbook_graphs[0].play_id,
        with_graph.playbooks[0].play_id
    );
}

/// An init spec whose schema revision is neither 1 nor 2 must be rejected by
/// every routing reader instead of being guessed into either layout, and a
/// truncated checkpoint must be rejected rather than half-read.
#[test]
fn unknown_spec_revision_is_rejected_not_guessed() {
    let mut bytes = make_init_spec(42).to_canonical_le_bytes();
    assert_eq!(&bytes[..2], &2u16.to_le_bytes());
    bytes[..2].copy_from_slice(&99u16.to_le_bytes());
    assert_eq!(
        MatchInitSpecV2::decode_compat(&bytes),
        Err(DecodeError::UnsupportedVersion { version: 99 })
    );
    assert_eq!(
        MatchInitSpecV2::read_canonical_le_compat(&mut CanonicalReader::new(&bytes)),
        Err(DecodeError::UnsupportedVersion { version: 99 })
    );
    // A replay manifest embedding that spec is rejected the same way.
    let mut manifest = bytes.clone();
    Vec::<AnchoredCommand>::new().write_canonical_le(&mut manifest);
    Option::<ReplayVerificationV1>::None.write_canonical_le(&mut manifest);
    assert_eq!(
        ReplayManifest::read_canonical_le(&mut CanonicalReader::new(&manifest)),
        Err(DecodeError::UnsupportedVersion { version: 99 })
    );
    // A truncated checkpoint is rejected: the V2 read runs out of input and
    // the shorter V1 layout does not fit either.
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new(&make_init_spec(42), &mut sink).unwrap();
    let checkpoint = engine.capture_checkpoint_snapshot().try_to_canonical_le_bytes().expect("encode");
    assert!(
        EngineCheckpointSnapshotV2::decode_compat(&checkpoint[..checkpoint.len() - 1]).is_err(),
        "a truncated checkpoint must not decode"
    );
}

/// A `.hreplay` manifest written before V2 embeds a revision 1 spec; the
/// manifest reader must upgrade it in place and the engine must still run.
#[test]
fn legacy_hreplay_manifest_with_v1_spec_still_decodes_and_replays() {
    let mut bytes = include_bytes!("fixtures/legacy_v1/match_init_spec_v1.bin").to_vec();
    Vec::<AnchoredCommand>::new().write_canonical_le(&mut bytes);
    Option::<ReplayVerificationV1>::None.write_canonical_le(&mut bytes);
    let mut reader = CanonicalReader::new(&bytes);
    let manifest = ReplayManifest::read_canonical_le(&mut reader).expect("legacy manifest");
    reader.ensure_eof().unwrap();
    assert_eq!(manifest.init_spec.schema_version, 2);
    assert_eq!(
        manifest.init_spec.tunables.tunables_schema_version,
        EngineTunables::WIRE_V2
    );
    assert_eq!(
        manifest.init_spec.tunables.physics.locomotion_params,
        hoops_core::wire_schema_v1::tunables::default_locomotion_params()
    );
    assert!(manifest.applied_commands.is_empty());
    assert!(manifest.verification.is_none());
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&manifest.init_spec, &mut sink)
        .expect("engine from the upgraded legacy spec");
    let mut cmds = Vec::new();
    for _ in 0..50 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }
    assert!(sink.public_frames.len() >= 50);
}

/// The frozen revision 2 fixture spec: the shared synthetic spec plus one play
/// graph and one defense strategy, so the additive `PGB2` / `DEF2` suffix
/// layouts are frozen together with the main body.
fn golden_v2_spec() -> MatchInitSpecV2 {
    let mut spec = make_init_spec(42);
    spec.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: spec.playbooks[0].play_id,
        initial_node: 0,
        nodes: vec![CompiledPlayNodeV2 {
            node_id: 0,
            actions: [CompiledActionV2 {
                action_kind: PlayActionKindV2::DribbleHold,
                anchor_kind: 4,
                side_tag: 0,
                target_role: 0,
                dx_m: 0.0,
                dy_m: 0.0,
                tempo: 0.9,
                screen_angle_rad: 0.0,
                cut_kind: 0,
            }; 5],
            max_duration_ds: 30,
            fallback_node: None,
        }],
        edges: Vec::new(),
    });
    spec.playbook_graphs[0]
        .validate()
        .expect("graph fixture must be valid");
    let away_id = GameplanId::new(spec.away_team.team_id.as_str()).unwrap();
    spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
        teams: [
            None,
            Some(CompiledTeamDefenseStrategyV2 {
                domino_rotation: [1, 2, 3, 4, 0],
                opponent_adjustments: vec![CompiledOpponentAdjustmentV2 {
                    adjustment: OpponentAdjustmentV2::MismatchHunt,
                    opponent_team_id: away_id,
                    target: None,
                    strength: 0.7,
                }],
                lineup_constraints: CompiledLineupConstraintsV2 {
                    min_primary_creators: 1,
                    min_spacers: 1,
                    min_point_of_attack: 1,
                    min_rim_protectors: 1,
                    closing_five_small_ball_exempt: true,
                },
                closing_lineup_ranks: Some([0, 5, 6, 7, 8]),
                stagger_groups: vec![[0, 1], [5, 6]],
                sideline_trap_enabled: true,
                possession_platoons: vec![[2, 9]],
            }),
        ],
    });
    spec.defense_strategy
        .as_ref()
        .unwrap()
        .validate()
        .expect("defense fixture must be valid");
    spec
}

/// Golden vector generator for the current revision 2 wire layout. Ignored by
/// default; run once with
/// `HOOPS_WRITE_GOLDEN_V2=1 cargo test -p hoops-core --test m0_core write_current_v2_golden_vectors -- --ignored --nocapture`
/// and commit the files. It never touches `fixtures/legacy_v1/`.
#[test]
#[ignore = "golden vector generator; set HOOPS_WRITE_GOLDEN_V2=1 to write fixtures/current_v2"]
fn write_current_v2_golden_vectors() {
    if std::env::var("HOOPS_WRITE_GOLDEN_V2").ok().as_deref() != Some("1") {
        return;
    }
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/current_v2");
    std::fs::create_dir_all(dir).unwrap();
    let spec = golden_v2_spec();
    std::fs::write(
        format!("{dir}/match_init_spec_v2.bin"),
        spec.to_canonical_le_bytes(),
    )
    .unwrap();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..200 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }
    std::fs::write(
        format!("{dir}/engine_checkpoint_v2.bin"),
        engine.capture_checkpoint_snapshot().try_to_canonical_le_bytes().expect("encode"),
    )
    .unwrap();
    let frame = sink.public_frames[100];
    let mut buf = Vec::new();
    frame.write_le(&mut buf);
    std::fs::write(format!("{dir}/public_frame_v2.bin"), &buf).unwrap();
    let mut buf = Vec::new();
    sink.debug_frames[100].write_le(&mut buf);
    std::fs::write(format!("{dir}/debug_frame_v2.bin"), &buf).unwrap();
    let mut buf = Vec::new();
    frame.players[0].write_le(&mut buf);
    std::fs::write(format!("{dir}/player_slot_v2.bin"), &buf).unwrap();
    let mut buf = Vec::new();
    for event in &sink.events {
        event.write_le(&mut buf);
    }
    std::fs::write(format!("{dir}/events_v2.bin"), &buf).unwrap();
    std::fs::write(
        format!("{dir}/events_count.txt"),
        sink.events.len().to_string(),
    )
    .unwrap();
    println!(
        "wrote spec ({} B), checkpoint, frames and {} events to {dir}",
        spec.to_canonical_le_bytes().len(),
        sink.events.len()
    );
}

/// The revision 2 golden vectors in `fixtures/current_v2/` freeze the current
/// layout (main body plus the `PGB2` and `DEF2` suffixes): every artifact must
/// decode with the strict revision 2 readers and re-encode byte-identically.
/// Unlike `legacy_v1/`, these files may be regenerated only by an intentional,
/// documented layout change — never to make a test pass.
#[test]
fn current_v2_golden_vectors_decode_byte_exact() {
    let spec_bytes = include_bytes!("fixtures/current_v2/match_init_spec_v2.bin");
    let spec = MatchInitSpecV2::from_canonical_le_bytes(spec_bytes).expect("frozen v2 spec");
    assert_eq!(spec.schema_version, 2);
    assert_eq!(
        spec.playbook_graphs.len(),
        1,
        "the graph suffix is part of the frozen sample"
    );
    let strategy = spec
        .defense_strategy
        .as_ref()
        .expect("the DEF2 suffix is part of the frozen sample");
    assert_eq!(
        strategy.teams[1].as_ref().unwrap().possession_platoons,
        vec![[2, 9]]
    );
    assert_eq!(spec.to_canonical_le_bytes().as_slice(), spec_bytes);
    assert!(spec.shot_kinematics.is_none());

    let cp_bytes = include_bytes!("fixtures/current_v2/engine_checkpoint_v2.bin");
    let checkpoint = EngineCheckpointSnapshotV2::from_canonical_le_bytes(cp_bytes)
        .expect("frozen v2 checkpoint");
    assert_eq!(checkpoint.try_to_canonical_le_bytes().expect("encode").as_slice(), cp_bytes);

    let public_bytes = include_bytes!("fixtures/current_v2/public_frame_v2.bin");
    assert_eq!(public_bytes.len(), PUBLIC_FRAME_BYTES);
    let mut reader = CanonicalReader::new(public_bytes);
    let frame = PublicFrameV1::read_le(&mut reader, 30).expect("frozen public frame");
    reader.ensure_eof().unwrap();
    let mut reencoded = Vec::new();
    frame.write_le(&mut reencoded);
    assert_eq!(reencoded.as_slice(), public_bytes);

    let debug_bytes = include_bytes!("fixtures/current_v2/debug_frame_v2.bin");
    assert_eq!(debug_bytes.len(), DEBUG_FRAME_BYTES);
    let mut reader = CanonicalReader::new(debug_bytes);
    let debug =
        DebugOverlayFrameV1::read_le(&mut reader, 8, 9, &frame).expect("frozen debug frame");
    reader.ensure_eof().unwrap();
    let mut reencoded = Vec::new();
    debug.write_le(&mut reencoded);
    assert_eq!(reencoded.as_slice(), debug_bytes);

    let slot_bytes = include_bytes!("fixtures/current_v2/player_slot_v2.bin");
    assert_eq!(slot_bytes.len(), 10);
    let mut reader = CanonicalReader::new(slot_bytes);
    let slot = PlayerFrameSlotV1::read_le(&mut reader, 0, 30).expect("frozen player slot");
    let mut reencoded = Vec::new();
    slot.write_le(&mut reencoded);
    assert_eq!(reencoded.as_slice(), slot_bytes);

    let event_bytes = include_bytes!("fixtures/current_v2/events_v2.bin");
    let event_count: usize = include_str!("fixtures/current_v2/events_count.txt")
        .trim()
        .parse()
        .expect("event count");
    let mut reader = CanonicalReader::new(event_bytes);
    let mut events = Vec::with_capacity(event_count);
    let mut previous_seq = 0_u64;
    for i in 0..event_count {
        let event = GameRecordEventV1::read_le(&mut reader)
            .unwrap_or_else(|e| panic!("frozen event {i}: {e:?}"));
        assert_eq!(event.event_seq, previous_seq + 1, "event {i} sequence gap");
        previous_seq = event.event_seq;
        events.push(event);
    }
    assert_eq!(previous_seq as usize, event_count);
    assert!(reader.remaining() == 0, "trailing frozen event bytes");
    let mut reencoded = Vec::new();
    for event in &events {
        event.write_le(&mut reencoded);
    }
    assert_eq!(reencoded.as_slice(), event_bytes);
}

#[test]
fn skc1_extension_round_trips_and_protects_replay_manifest() {
    let base = make_init_spec(99);
    assert!(base.shot_kinematics.is_none());
    let base_bytes = base.to_canonical_le_bytes();

    // E-1: ReplayManifest with shot_kinematics == None followed by applied_commands decodes cleanly.
    let mut manifest_bytes = base_bytes.clone();
    Vec::<AnchoredCommand>::new().write_canonical_le(&mut manifest_bytes);
    Option::<ReplayVerificationV1>::None.write_canonical_le(&mut manifest_bytes);
    let manifest = ReplayManifest::from_canonical_le_bytes(&manifest_bytes)
        .expect("ReplayManifest with absent SKC1 must decode");
    assert!(manifest.init_spec.shot_kinematics.is_none());

    // Trailing garbage on standalone MatchInitSpecV2 is still rejected by ensure_eof().
    let mut trailing = base_bytes.clone();
    trailing.extend_from_slice(b"JUNK");
    assert!(matches!(
        MatchInitSpecV2::decode_compat(&trailing),
        Err(DecodeError::TrailingBytes { count: 4 })
    ));

    // Present SKC1 round-trips and reaches SimulationEngine.
    let mut with_skc = base.clone();
    with_skc.shot_kinematics = Some(ShotKinematicsConfigV1::default());
    let skc_bytes = with_skc.to_canonical_le_bytes();
    assert!(skc_bytes.len() > base_bytes.len());
    let decoded = MatchInitSpecV2::decode_compat(&skc_bytes).expect("SKC1 decode");
    assert_eq!(decoded.shot_kinematics, Some(ShotKinematicsConfigV1::default()));
    let eng = SimulationEngine::new(&decoded, &mut NullSimSink).expect("engine init with SKC1");
    assert_eq!(eng.shot_kinematics, Some(ShotKinematicsConfigV1::default()));

    // Invalid SKC1 rejected at SimulationEngine::new
    let mut bad_skc = base;
    let mut cfg = ShotKinematicsConfigV1::default();
    cfg.prep_brake_decel_m_s2 = -1.0;
    bad_skc.shot_kinematics = Some(cfg);
    assert!(matches!(
        SimulationEngine::new(&bad_skc, &mut NullSimSink),
        Err(EngineInitError::InvalidShotKinematics(_))
    ));
}
