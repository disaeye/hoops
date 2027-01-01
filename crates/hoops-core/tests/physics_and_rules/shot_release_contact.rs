//! ISS-004 定向判例：离手到早期飞行的「机会 → 触球 → 裁决」链条。
//!
//! 固定关系（不调任何概率常量）：
//! 1. 出手后**第一拍**飞行就执行手-球扫掠，合法封盖在这一拍结算（不存在“扫掠从第 2 拍起”的空窗）；
//! 2. 受保护球（框上下降、仍有得分机会）被触及判干扰球，而不是记成封盖；
//! 3. 未起跳（站在地面）的防守人即使手正好在球路上也不产生接触；
//! 4. 飞行中“起跳封盖”只能在出手后第 2 拍及以后被触发（第 1 拍不触发）。
//!
//! 这些是机制边界的事实固定，不宣称离手阶段的概率粗判已改为几何判定，
//! 也不宣称底角弹道或进攻干扰球路径已完整（见 docs/CODE_ISSUES.md 的 ISS-004）。

use crate::common;
use common::make_init_spec_with_ruleset;
use hoops_core::model::GRAVITY_M_S2;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::*;

const HAND_OFFSET_M: f64 = 0.35;
const SIM_TICK_AT_RELEASE: u32 = 10;
/// 出手后的第一拍飞行：出手拍把球放到离手点并切到 `ShotInFlight`，下一拍才推进球。
const FIRST_FLIGHT_TICK: u32 = 1;

struct FlightScene {
    engine: SimulationEngine,
    sink: VecSimSink,
    defender_roster: u8,
}

/// 构造一个「球已在空中、出手已提交」的固定场景。
fn flight_scene(
    elapsed_ticks: u32,
    ball_position: [f64; 3],
    ball_velocity: [f64; 3],
    defender: (f64, f64, f64, f64, f64),
) -> FlightScene {
    let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();

    let defender_roster = engine.state.team_states[1].active_lineup_slots[0];
    assert_ne!(defender_roster, 0xFF, "away slot 0 must be on court");

    engine.state.game_phase = GamePhase::ShotInFlight;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.sim_tick = SIM_TICK_AT_RELEASE;
    engine.state.ball.ball_state = BallState::ShotFlight;
    engine.state.ball.owner_slot = None;
    engine.state.ball.position_m = ball_position;
    engine.state.ball.velocity_m_s = ball_velocity;
    engine.state.ball.rim_touched_this_shot = false;
    engine.state.ball.backboard_contact_this_shot = BackboardContact::None;
    engine.state.ball.shot_ctx = Some(ShotContext {
        shot_id: 1,
        shooter_roster_idx: engine.state.team_states[0].active_lineup_slots[0],
        assist_roster_idx: None,
        blocker_roster_idx: None,
        shot_value: 2,
        ground_truth_is_three_pointer: false,
        release_zone: 2,
        release_x_mm: 0,
        release_y_mm: 0,
        intended_outcome: IntendedOutcomeClass::Swish,
        release_tick: SIM_TICK_AT_RELEASE - elapsed_ticks,
        release_game_clock_ds: 4800,
        whistle_tick: None,
        whistle_game_clock_ds: None,
        deferred_foul_call: None,
        flight_resolved_tick: None,
        basket_scored_tick: None,
        rim_touched: false,
        backboard_contact: BackboardContact::None,
        released_before_shot_clock_zero: true,
    });
    set_clocks_exact_ds(&mut engine.state, 4800, Some(120));
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;

    // 其余球员远离球路并保持站立，避免无关接触/起跳进入本判例。
    for slot in 0..10usize {
        let roster = if slot < 5 {
            engine.state.team_states[0].active_lineup_slots[slot]
        } else {
            engine.state.team_states[1].active_lineup_slots[slot - 5]
        };
        if roster == 0xFF {
            continue;
        }
        let p = &mut engine.state.players[usize::from(roster)];
        p.x_m = -9.0;
        p.y_m = -7.0 + 1.5 * slot as f64;
        p.z_m = 0.0;
        p.vz_m_s = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.facing_rad = 0.0;
        p.action_state = PlayerActionState::Idle;
        p.action_timer_ds = 0;
    }

    let (x, y, z, vz, facing) = defender;
    let p = &mut engine.state.players[usize::from(defender_roster)];
    p.x_m = x;
    p.y_m = y;
    p.z_m = z;
    p.vz_m_s = vz;
    p.facing_rad = facing;
    p.action_state = if z > 0.05 || vz > 0.05 {
        PlayerActionState::ContestJump
    } else {
        PlayerActionState::Idle
    };
    p.action_timer_ds = 5;

    FlightScene {
        engine,
        sink,
        defender_roster,
    }
}

fn standing_reach_m(engine: &SimulationEngine, roster: u8) -> f64 {
    let rank = usize::from(roster).saturating_sub(15);
    engine.teams[1].players[rank].physical.standing_reach_cm / 100.0
}

/// 让球在 `t` 秒时（线性扫掠口径）正好经过防守人手部，球的弹道在 `flight_s` 秒落到篮筐中心。
type PathJumperSample = ([f64; 3], [f64; 3], (f64, f64, f64, f64, f64));

fn on_path_jumper(
    engine: &SimulationEngine,
    reach_m: f64,
    t: f64,
    flight_s: f64,
    distance_from_rim_m: f64,
    defender_z: f64,
    defender_vz: f64,
) -> PathJumperSample {
    let rim = engine.geom.rim_xy(1.0);
    let rim_z = engine.geom.rim_height_m;
    // 手部起点高度 = 站立摸高 + 起跳高度；球在 t 时刻必须与手重合。
    let hand_z_at_contact = reach_m + defender_z + defender_vz * t;
    let bz = (hand_z_at_contact
        - (t / flight_s) * (rim_z + 0.5 * GRAVITY_M_S2 * flight_s * flight_s))
        / (1.0 - t / flight_s);
    let vz = (rim_z - bz + 0.5 * GRAVITY_M_S2 * flight_s * flight_s) / flight_s;
    let bx = rim.0 - distance_from_rim_m;
    let vx = distance_from_rim_m / flight_s;
    let ball_at_contact = [bx + vx * t, 0.0, bz + vz * t];
    let hand_start_x = ball_at_contact[0];
    let player_x = hand_start_x - HAND_OFFSET_M; // facing = 0 → 手在身前 0.35 m
    (
        [bx, 0.0, bz],
        [vx, 0.0, vz],
        (player_x, 0.0, defender_z, defender_vz, 0.0),
    )
}

fn shot_resolved(sink: &VecSimSink) -> Option<&GameRecordEventPayload> {
    sink.events
        .iter()
        .map(|event| &event.payload)
        .find(|payload| matches!(payload, GameRecordEventPayload::ShotResolved { .. }))
}

#[test]
fn legal_block_resolves_on_the_first_flight_tick() {
    let probe = {
        let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        SimulationEngine::new(&spec, &mut sink).unwrap()
    };
    let reach_m = standing_reach_m(&probe, probe.state.team_states[1].active_lineup_slots[0]);
    let (ball_position, ball_velocity, defender) =
        on_path_jumper(&probe, reach_m, 0.045, 1.0, 5.0, 0.40, 1.0);

    let mut scene = flight_scene(FIRST_FLIGHT_TICK, ball_position, ball_velocity, defender);
    let status = step_with_batch_ai(&mut scene.engine, &mut scene.sink, &mut Vec::new());
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "unexpected status: {status:?}"
    );

    let payload = shot_resolved(&scene.sink).expect("legal block must resolve the shot");
    match payload {
        GameRecordEventPayload::ShotResolved {
            is_blocked,
            blocker_roster_idx,
            outcome_class,
            telemetry,
            points_awarded,
            ..
        } => {
            assert_eq!(
                *is_blocked, 1,
                "an ascending untouched ball is a legal block"
            );
            assert_eq!(*outcome_class, IntendedOutcomeClass::Blocked as u8);
            assert_eq!(*points_awarded, 0);
            assert_eq!(*blocker_roster_idx, scene.defender_roster);
            assert_eq!(
                telemetry.flight_resolved_tick, SIM_TICK_AT_RELEASE,
                "the hand sweep must cover the first tick after release"
            );
        }
        other => panic!("unexpected payload: {other:?}"),
    }
    assert_eq!(scene.engine.state.game_phase, GamePhase::ReboundScramble);
}

#[test]
fn protected_ball_above_the_rim_is_goaltending_not_a_block() {
    let probe = {
        let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        SimulationEngine::new(&spec, &mut sink).unwrap()
    };
    let reach_m = standing_reach_m(&probe, probe.state.team_states[1].active_lineup_slots[0]);
    let rim = probe.geom.rim_xy(1.0);
    let rim_z = probe.geom.rim_height_m;
    let flight_s = 0.25;
    let distance = 0.60;
    let bz = rim_z + 0.45;
    let vx = distance / flight_s;
    let vz = (rim_z - bz + 0.5 * GRAVITY_M_S2 * flight_s * flight_s) / flight_s;
    assert!(vz < 0.0, "the fixed ball must already be descending");
    let bx = rim.0 - distance;
    let t = 0.05;
    let defender_vz = 0.5;
    let hand_z_at_contact = bz + vz * t;
    let defender_z = hand_z_at_contact - defender_vz * t - reach_m;
    assert!(
        defender_z > 0.05,
        "the fixed defender must be airborne, got z={defender_z}"
    );
    let player_x = bx + vx * t - HAND_OFFSET_M;

    let mut scene = flight_scene(
        FIRST_FLIGHT_TICK,
        [bx, 0.0, bz],
        [vx, 0.0, vz],
        (player_x, 0.0, defender_z, defender_vz, 0.0),
    );
    let status = step_with_batch_ai(&mut scene.engine, &mut scene.sink, &mut Vec::new());
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "unexpected status: {status:?}"
    );

    let payload = shot_resolved(&scene.sink).expect("protected ball must be resolved");
    match payload {
        GameRecordEventPayload::ShotResolved {
            is_blocked,
            is_goaltend,
            outcome_class,
            points_awarded,
            ..
        } => {
            assert_eq!(
                *is_blocked, 0,
                "a descending ball above the rim is not a legal block"
            );
            assert_eq!(*is_goaltend, 1);
            assert_eq!(*outcome_class, IntendedOutcomeClass::Goaltended as u8);
            assert_eq!(*points_awarded, 2);
        }
        other => panic!("unexpected payload: {other:?}"),
    }
    assert!(scene.sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_GOALTEND as u16
    )));
}

#[test]
fn grounded_defender_hand_on_the_ball_path_never_touches() {
    let probe = {
        let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        SimulationEngine::new(&spec, &mut sink).unwrap()
    };
    let reach_m = standing_reach_m(&probe, probe.state.team_states[1].active_lineup_slots[0]);
    // 与合法封盖判例完全相同的几何，只是防守人站在地面（z = 0、vz = 0）。
    let (ball_position, ball_velocity, defender) =
        on_path_jumper(&probe, reach_m, 0.045, 1.0, 5.0, 0.0, 0.0);

    let mut scene = flight_scene(FIRST_FLIGHT_TICK, ball_position, ball_velocity, defender);
    let status = step_with_batch_ai(&mut scene.engine, &mut scene.sink, &mut Vec::new());
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "unexpected status: {status:?}"
    );

    assert!(
        shot_resolved(&scene.sink).is_none(),
        "a grounded hand must not resolve the shot"
    );
    assert_eq!(scene.engine.state.game_phase, GamePhase::ShotInFlight);
    let moved = scene.engine.state.ball.position_m[0] - ball_position[0];
    assert!(
        moved > 0.3,
        "the untouched ball must keep flying, moved {moved}"
    );
}

#[test]
fn in_flight_contest_jump_cannot_start_before_the_second_flight_tick() {
    let probe = {
        let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        SimulationEngine::new(&spec, &mut sink).unwrap()
    };
    let rim = probe.geom.rim_xy(1.0);
    let rim_z = probe.geom.rim_height_m;
    let flight_s = 0.25;
    let distance = 0.60;
    let bz = rim_z + 0.45;
    let vx = distance / flight_s;
    let vz = (rim_z - bz + 0.5 * GRAVITY_M_S2 * flight_s * flight_s) / flight_s;
    let bx = rim.0 - distance;
    // 站在球后 1.2 m：满足起跳触发半径，但手够不到球。
    let defender = (bx - 1.2, 0.0, 0.0, 0.0, 0.0);

    for (elapsed, expect_jump) in [(FIRST_FLIGHT_TICK, false), (FIRST_FLIGHT_TICK + 1, true)] {
        let mut scene = flight_scene(elapsed, [bx, 0.0, bz], [vx, 0.0, vz], defender);
        let status = step_with_batch_ai(&mut scene.engine, &mut scene.sink, &mut Vec::new());
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "unexpected status: {status:?}"
        );
        let jumped = scene.engine.state.players[usize::from(scene.defender_roster)].action_state
            == PlayerActionState::ContestJump;
        assert_eq!(
            jumped, expect_jump,
            "elapsed flight ticks = {elapsed} (jump gate)"
        );
        assert!(
            shot_resolved(&scene.sink).is_none(),
            "this fixture must not resolve the shot"
        );
    }
}
