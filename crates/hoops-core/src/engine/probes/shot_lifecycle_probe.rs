use crate::engine::SimulationEngine;
use crate::enums::{
    BallState, CommandSide, DribbleStatus, GamePhase, PivotFoot, PlayerActionState,
};
use crate::model::NullSimSink;
use crate::state::{FootworkRecord, PendingShotRelease, ShotLifecycleState, ShotPhase};
use crate::test_common::make_init_spec;

#[test]
fn clear_pending_shot_clears_only_shot_owned_state_and_preserves_footwork_and_verticals() {
    let spec = make_init_spec(42);
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;

    let shooter = usize::from(engine.state.team_states[0].active_lineup_slots[0]);

    // 1. Direct clear during GroundPrep preserves FootworkRecord and z/vz.
    let ground_prep_footwork = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::Left,
        steps_since_gather: 1,
        pivot_pos_mm: Some((6_200, -1_400)),
        gather_tick: Some(40),
        gather_game_clock_ds: Some(4_500),
        landed_simultaneously_after_step1: false,
        pivot_lifted_for_shot_or_pass: false,
        gather_on_air_catch: false,
        foot_touched_down_while_lifted: false,
        jump_tick: None,
        release_tick: None,
    };
    {
        let p = &mut engine.state.players[shooter];
        p.footwork = ground_prep_footwork;
        p.z_m = 0.0;
        p.vz_m_s = 0.0;
        p.shot_windup_ticks = 3;
        p.action_state = PlayerActionState::ShootJumper;
    }
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter as u8,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::GroundPrep,
        takeoff_at_tick: Some(42),
        release_at_tick: Some(44),
        takeoff_snapshot: None,
    };

    engine.clear_pending_shot();

    assert!(engine.state.ball.pending_release.is_none());
    assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
    assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
    assert_eq!(engine.state.players[shooter].footwork, ground_prep_footwork);
    assert_eq!(engine.state.players[shooter].z_m, 0.0);
    assert_eq!(engine.state.players[shooter].vz_m_s, 0.0);

    // 2. Direct clear during AirRise preserves airborne FootworkRecord and z/vz.
    let air_rise_footwork = FootworkRecord {
        dribble_status: DribbleStatus::AirborneWithBall,
        pivot_foot: PivotFoot::Right,
        steps_since_gather: 2,
        pivot_pos_mm: Some((7_100, 900)),
        gather_tick: Some(50),
        gather_game_clock_ds: Some(4_400),
        landed_simultaneously_after_step1: false,
        pivot_lifted_for_shot_or_pass: true,
        gather_on_air_catch: false,
        foot_touched_down_while_lifted: false,
        jump_tick: Some(51),
        release_tick: None,
    };
    {
        let p = &mut engine.state.players[shooter];
        p.footwork = air_rise_footwork;
        p.z_m = 0.34;
        p.vz_m_s = 2.15;
        p.shot_windup_ticks = 2;
        p.action_state = PlayerActionState::Layup;
    }
    engine.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: shooter as u8,
        is_catch_and_shoot: true,
        deferred_foul: None,
    });
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::AirRise,
        takeoff_at_tick: Some(51),
        release_at_tick: Some(53),
        takeoff_snapshot: None,
    };

    engine.clear_pending_shot();

    assert!(engine.state.ball.pending_release.is_none());
    assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
    assert_eq!(engine.state.players[shooter].shot_windup_ticks, 0);
    assert_eq!(engine.state.players[shooter].footwork, air_rise_footwork);
    assert_eq!(engine.state.players[shooter].z_m, 0.34);
    assert_eq!(engine.state.players[shooter].vz_m_s, 2.15);

    // 3. Orphaned shot_lifecycle without pending_release is also cleared cleanly.
    engine.state.shot_lifecycle = ShotLifecycleState {
        phase: ShotPhase::GroundPrep,
        takeoff_at_tick: Some(60),
        release_at_tick: Some(62),
        takeoff_snapshot: None,
    };
    engine.clear_pending_shot();
    assert_eq!(engine.state.shot_lifecycle, ShotLifecycleState::default());
    assert_eq!(engine.state.players[shooter].footwork, air_rise_footwork);
    assert_eq!(engine.state.players[shooter].z_m, 0.34);
    assert_eq!(engine.state.players[shooter].vz_m_s, 2.15);
}
