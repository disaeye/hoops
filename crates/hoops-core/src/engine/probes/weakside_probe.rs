//! DEC-weak-side: in-process responsibility snapshot for a fixed PnR drive scene.
use crate::engine::*;
use crate::execution_hooks::{self, DecisionPoint, TeamSide};
use crate::model::VecSimSink;
use std::sync::{Arc, Mutex};

use crate::test_common as common;

#[derive(Debug, Clone, Copy)]
struct Responsibility {
    scheme: &'static str,
    matchup: [u8; 5],
    low_man: Option<u8>,
    double_team: Option<u8>,
    zone_roles: [u8; 5],
    targets: [(i16, i16); 5],
    flags: [u8; 5],
    actions: [PlayerActionState; 5],
    lineups: [u8; 5],
}

type CoordinationSeen = Arc<Mutex<Vec<execution_hooks::DefenseCoordinationObservation>>>;

fn spec_for(scheme: &str) -> MatchInitSpecV2 {
    let mut spec = common::make_init_spec(96);
    let mut gameplan = common::make_defense(scheme);
    gameplan.gameplan_id = GameplanId::new(scheme).unwrap();
    gameplan.base_scheme = match scheme {
        "blitz" => 2,
        "zone" => 3,
        _ => 0,
    };
    spec.defenses.clear();
    spec.defenses.push(gameplan);
    spec.away_team.tactics.defensive_gameplan_id = GameplanId::new(scheme).unwrap();

    // Role 3 sets a real ball screen for role 0. The weak-side corner shooter
    // remains a separate, live man matchup (home slot 1).
    spec.playbooks[0].phases[0].actions[3].0 = PlayActionKindV2::SetScreen as u8;
    spec.playbooks[0].phases[0].actions[3].3 = 0;
    spec
}

fn policies(seen: CoordinationSeen) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::CoordinateDefense, _>(
            "record_coordination",
            move |request, _| {
                seen.lock().unwrap().push(*request.observation);
                Ok(None)
            },
        )
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(
            TeamSide::Away,
            execution_hooks::CoordinateDefense::ID,
            "record_coordination",
        )
        .unwrap();
    policies
}

fn scene(scheme: &'static str, seen: CoordinationSeen) -> (SimulationEngine, VecSimSink) {
    let spec = spec_for(scheme);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::from_raw_slots([0, 1, 2, 4, 3]);
    engine.state.transition_window_ds[0] = 0;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [9.0, 0.0, 1.0];
    engine.state.players[0].x_m = 9.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.players[0].vx_m_s = 0.0;
    engine.state.players[0].vy_m_s = 0.0;
    engine.state.players[0].action_state = PlayerActionState::Drive;
    engine.state.players[0].action_timer_ds = 8;
    engine.state.players[0].footwork.dribble_status = DribbleStatus::Dribbling;
    engine.state.active_drive_corridor = 0;
    engine.state.active_drive_target_xy = [10.6, 1.0];

    // Home slots: handler 0, weak-side corner shooter 1, remaining spacers,
    // and screener 3 (lineup slot 4). Away matchups begin identity.
    for slot in 1..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        let p = &mut engine.state.players[roster];
        let (x, y) = match slot {
            1 => (12.0, 6.7),
            2 => (12.0, 5.8),
            3 => (4.0, -4.3),
            4 => (10.8, -0.1),
            _ => unreachable!(),
        };
        p.x_m = x;
        p.y_m = y;
        p.z_m = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.action_state = if slot == 4 {
            PlayerActionState::SetScreen
        } else {
            PlayerActionState::Idle
        };
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        let p = &mut engine.state.players[roster];
        let (x, y) = match slot {
            0 => (10.5, 0.1), // on-ball handler defender
            1 => (6.7, 0.0),  // original weak-side shooter defender / low man candidate
            2 => (9.7, 0.7),
            3 => (9.4, 2.0),
            _ => (8.7, 3.5),
        };
        p.x_m = x;
        p.y_m = y;
        p.z_m = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.action_state = PlayerActionState::Idle;
    }
    // The handler's committed drive gives the low-man gate its actual trigger;
    // do not fake a double-team or write an unobserved help result.
    engine.state.players[0].action_state = PlayerActionState::Drive;
    engine.state.players[0].action_timer_ds = 8;
    engine.state.players[0].vx_m_s = 0.4;
    engine.state.players[0].paint_timer_ds = 15;
    engine.state.active_drive_target_xy = [10.5, 0.8];
    (engine, sink)
}

fn capture(
    scheme: &'static str,
) -> (
    Responsibility,
    Vec<execution_hooks::DefenseCoordinationObservation>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (mut engine, mut sink) = scene(scheme, seen.clone());
    // The request/coordination snapshot and target are both sampled on the same
    // completed live tick; the probe does not search seeds or inject outcomes.
    engine.step(&mut sink);
    let snapshot = *engine.defense_responsibility_probe[1]
        .as_ref()
        .expect("defensive coordination captured");
    let frame = engine.last_debug_frame;
    let targets = core::array::from_fn(|slot| {
        (
            frame.player_debug[5 + slot].target_x_cm,
            frame.player_debug[5 + slot].target_y_cm,
        )
    });
    let flags = core::array::from_fn(|slot| frame.player_debug[5 + slot].debug_flags);
    let actions = core::array::from_fn(|slot| {
        let roster = engine.state.team_states[1].active_lineup_slots[slot];
        engine.state.players[usize::from(roster)].action_state
    });
    let report = Responsibility {
        scheme,
        matchup: snapshot.matchups,
        low_man: snapshot.low_man,
        double_team: snapshot.double_team,
        zone_roles: snapshot.zone_roles,
        targets,
        flags,
        actions,
        lineups: engine.state.team_states[1].active_lineup_slots,
    };
    let requests = seen.lock().unwrap().clone();
    (report, requests)
}

#[test]
fn drop_blitz_and_zone_capture_named_help_and_assignment_responsibilities() {
    let (drop, drop_requests) = capture("drop");
    let (blitz, blitz_requests) = capture("blitz");
    let (zone, zone_requests) = capture("zone");

    assert_eq!(drop.matchup, [0, 1, 2, 3, 4]);
    assert_eq!(blitz.matchup, drop.matchup);
    assert_eq!(
        zone.matchup, drop.matchup,
        "zone responsibilities do not mutate man matchups"
    );
    assert!(drop_requests.iter().any(|r| r.matchups == drop.matchup));
    assert!(blitz_requests.iter().any(|r| r.matchups == blitz.matchup));
    assert!(zone_requests.iter().any(|r| r.matchups == zone.matchup));
    assert_eq!(drop.lineups, blitz.lineups);
    assert_eq!(zone.lineups, drop.lineups);

    assert!(
        drop.double_team.is_none(),
        "drop does not invent a second defender"
    );
    assert!(
        blitz.double_team.is_none(),
        "Blitz screen coverage is not an engine double-team assignment"
    );
    assert_eq!(drop.zone_roles, [0, 1, 2, 3, 4]);
    assert_ne!(
        zone.zone_roles,
        [0, 1, 2, 3, 4],
        "2-3 responsibilities use skill-based zone-role mapping"
    );
    assert_eq!(drop.low_man, Some(2));
    assert_eq!(blitz.low_man, Some(2));
    assert_eq!(drop.scheme, "drop");
    assert_eq!(blitz.scheme, "blitz");
    assert_eq!(zone.scheme, "zone");
    assert_eq!(
        drop.lineups[2] - 15,
        2,
        "low man is the defender originally matched to weak-side shooter slot 2"
    );
    assert_eq!(drop.matchup[usize::from(drop.low_man.unwrap())], 2);
    assert_ne!(
        drop.actions[2],
        PlayerActionState::Closeout,
        "drop retains its original shooter assignment"
    );
    assert_ne!(
        blitz.actions[2],
        PlayerActionState::Closeout,
        "a PnR roller tag is not an X-Out closeout duty"
    );

    assert_ne!(
        drop.flags[2] & (1 << 3),
        0,
        "the committed drive invokes low-man rim protection even under Drop"
    );
    assert_ne!(
        blitz.flags[2] & (1 << 3),
        0,
        "the same committed drive assigns the low man under Blitz"
    );
    assert_ne!(
        blitz.actions[2],
        PlayerActionState::Closeout,
        "tagging the roller is not a commitment to close out the corner shooter"
    );
    assert_eq!(
        zone.flags[2] & (1 << 3),
        0,
        "2-3 zone shifts by its assigned anchor, not man LowMan tag"
    );
    assert_eq!(
        drop.targets[2], blitz.targets[2],
        "same committed drive/LowMan slot may yield the same target under Drop and Blitz"
    );
    assert_eq!(
        drop.matchup[2], 2,
        "the helper retains its original shooter matchup while tagging the roller"
    );
    assert_eq!(
        blitz.matchup[2], 2,
        "Blitz does not assign another defender to fill the helper's weak-side matchup"
    );
    assert_ne!(
        zone.targets[2], drop.targets[2],
        "zone anchor/ball shift is distinct from the man-coverage helper target"
    );

    // Explicitly expose the unresolved responsibility question: these structures
    // record who is tagged/assigned, not who inherits the help defender's original
    // shooter once the drive/roller threat ends. Do not infer a fill from proximity.
}
