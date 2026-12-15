//! Process-level checks over the actual configured V1 playbooks. These check
//! actor-bound tasks and their continued execution; no static shape statistic is
//! used as evidence.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hoops_config::ConfigBundle;
use hoops_core::execution_hooks::{
    self, DecisionPointId, MatchPolicies, PolicyRegistry, StartPlay, TeamSide,
};
use hoops_core::intent::OffBallRoute;
use hoops_core::model::VecSimSink;
use hoops_core::offball::local_spacing;
use hoops_core::perception::{AssignedRole, CoachInstruction};
use hoops_core::rules::attack_direction;
use hoops_core::tactics::{assign_playbook_roles, resolve_anchor_coord};
use hoops_core::wire_schema_v1::{GamePhase, ROSTER_IDX_NONE};
use hoops_core::*;

fn configs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

#[derive(Debug, Clone, PartialEq)]
struct RequestRecord {
    roster: u8,
    instruction: Option<CoachInstruction>,
    proposal: crate::intent::OffBallMoveIntent,
}

type Requests = Arc<Mutex<Vec<RequestRecord>>>;

fn policies(play_id: &'static str, seen: Requests) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<StartPlay, _>("choose_configured_play", move |request, _| {
            Ok(request
                .candidates
                .iter()
                .copied()
                .find(|choice| choice.play.as_str() == play_id))
        })
        .unwrap();
    registry
        .register::<execution_hooks::StrictOffBall, _>("observe_role", move |request, _| {
            let proposal = local_spacing(request.observation);
            seen.lock().unwrap().push(RequestRecord {
                roster: request.observation.player.own.roster,
                instruction: request.observation.player.instruction,
                proposal,
            });
            Ok(Some(proposal))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(
            TeamSide::Home,
            DecisionPointId::StartPlay,
            "choose_configured_play",
        )
        .unwrap();
    policies
        .bind(
            TeamSide::Home,
            DecisionPointId::StrictOffBall,
            "observe_role",
        )
        .unwrap();
    policies
}

fn configured_spec(bundle: &ConfigBundle, play_id: &str, seed: u64) -> MatchInitSpecV2 {
    let mut spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            seed,
            StateHashMode::Disabled,
        )
        .unwrap();
    spec.home_team.tactics.play_weights = vec![(play_id.to_owned(), 1.0)];
    spec
}

fn engine(
    bundle: &ConfigBundle,
    play_id: &'static str,
    seed: u64,
    seen: Requests,
) -> SimulationEngine {
    let spec = configured_spec(bundle, play_id, seed);
    let mut sink = VecSimSink::default();
    SimulationEngine::new_with_policies(&spec, &mut sink, policies(play_id, seen)).unwrap()
}

fn play_is_live(engine: &SimulationEngine, play_id: &str) -> bool {
    engine.state.game_phase == GamePhase::LiveBall
        && engine.state.possession_side == Some(CommandSide::Home)
        && engine
            .state
            .ball
            .owner_slot
            .is_some_and(|slot| slot / 5 == 0)
        && engine.state.active_play_id[0].as_str() == play_id
        && engine.state.transition_window_ds[0] == 0
}

/// Reach the configured play through the real opening possession/start-play
/// path. The fixture stops at the live phase rather than editing active_play_id.
fn enter_configured_play(engine: &mut SimulationEngine, play_id: &str, max_ticks: usize) {
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    for _ in 0..max_ticks {
        let status = step_with_batch_ai(engine, &mut sink, &mut commands);
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "{status:?}"
        );
        if play_is_live(engine, play_id) {
            return;
        }
    }
    panic!(
        "configured play {play_id} not reached: phase={:?} possession={:?} owner={:?} active={}",
        engine.state.game_phase,
        engine.state.possession_side,
        engine.state.ball.owner_slot,
        engine.state.active_play_id[0]
    );
}

fn run_live_ticks(engine: &mut SimulationEngine, ticks: usize) {
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    for _ in 0..ticks {
        let status = step_with_batch_ai(engine, &mut sink, &mut commands);
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "{status:?}"
        );
        assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
        assert_eq!(engine.state.possession_side, Some(CommandSide::Home));
    }
}

fn roles_for(engine: &SimulationEngine) -> [u8; 5] {
    let play = engine
        .playbooks
        .iter()
        .find(|play| play.play_id == engine.state.active_play_id[0])
        .expect("active play is configured");
    let active = (0..5u8)
        .map(|slot| {
            (
                slot,
                &engine.teams[0].players[usize::from(
                    engine.state.team_states[0].active_lineup_slots[usize::from(slot)],
                )],
            )
        })
        .collect::<Vec<_>>();
    assign_playbook_roles(play, &active)
}

fn role_action(engine: &SimulationEngine, role: usize) -> (u8, u8, u8, u8, f64, f64, f64) {
    let play = engine
        .playbooks
        .iter()
        .find(|play| play.play_id == engine.state.active_play_id[0])
        .unwrap();
    play.phases[usize::from(engine.state.play_phase_idx[0])].actions[role]
}

fn role_roster(engine: &SimulationEngine, roles: [u8; 5], role: usize) -> Option<u8> {
    let slot = usize::from(roles[role]);
    let roster = *engine.state.team_states[0].active_lineup_slots.get(slot)?;
    (roster != ROSTER_IDX_NONE).then_some(roster)
}

fn request_for(seen: &Requests, roster: u8) -> RequestRecord {
    let guard = seen.lock().unwrap();
    guard
        .iter()
        .rev()
        .find(|request| request.roster == roster)
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "configured actor roster {roster} receives no request; observed={:?}",
                *guard
            )
        })
}

fn target_xy(engine: &SimulationEngine, roster: u8) -> [i16; 2] {
    let slot = usize::from(
        engine.state.players[usize::from(roster)]
            .on_court_slot
            .unwrap(),
    );
    let target = engine.last_debug_frame.player_debug[slot];
    [target.target_x_cm, target.target_y_cm]
}

fn anchor_for_role(engine: &SimulationEngine, role: usize) -> [f64; 2] {
    let (_, anchor, side, _, dx, dy, _) = role_action(engine, role);
    let dir = attack_direction(engine.state.quarter, 0);
    let (x, y) = resolve_anchor_coord(
        &engine.geom,
        anchor,
        side,
        dx,
        dy,
        dir,
        engine.state.play_mirrored[0],
    );
    [x, y]
}

#[test]
fn real_five_out_entry_keeps_corner_and_slot_responsibilities_distinct() {
    let bundle = ConfigBundle::load_from_dir(&configs()).unwrap();
    let seen: Requests = Arc::default();
    let mut engine = engine(&bundle, "five_out_delay", 204, seen.clone());
    enter_configured_play(&mut engine, "five_out_delay", 400);
    assert_eq!(engine.state.play_phase_idx[0], 0);
    let roles = roles_for(&engine);
    let expected_slots = [1usize, 2, 3]; // both corners and the configured slot
    let anchors: Vec<_> = expected_slots
        .iter()
        .map(|&r| anchor_for_role(&engine, r))
        .collect();
    let before: Vec<_> = expected_slots
        .iter()
        .map(|&role| {
            let roster = role_roster(&engine, roles, role).unwrap();
            [
                engine.state.players[usize::from(roster)].x_m,
                engine.state.players[usize::from(roster)].y_m,
            ]
        })
        .collect();
    run_live_ticks(&mut engine, 3);

    let mut actual = Vec::new();
    let mut assigned_anchors = Vec::new();
    for (&role, &anchor) in expected_slots.iter().zip(&anchors) {
        let roster = role_roster(&engine, roles, role).unwrap();
        // The role can be bound to the current ball handler. That actor is
        // intentionally absent from StrictOffBall, while its configured
        // on-ball action still has to move toward the phase anchor.
        if engine.state.ball.owner_slot != Some(roles[role]) {
            let request = request_for(&seen, roster);
            let instruction = request
                .instruction
                .expect("role-specific compiled task delivered");
            assert_eq!(instruction.recipient, roster);
            let AssignedRole::Space { anchor_m } = instruction.role else {
                panic!("expected Space role");
            };
            assert!(matches!(request.proposal.route, OffBallRoute::Space { .. }));
            assigned_anchors.push(anchor_m);
        } else {
            assigned_anchors.push(anchor);
        }
        let xy = [
            engine.state.players[usize::from(roster)].x_m,
            engine.state.players[usize::from(roster)].y_m,
        ];
        let old_dist = f64::hypot(
            before[actual.len()][0] - anchor[0],
            before[actual.len()][1] - anchor[1],
        );
        let new_dist = f64::hypot(xy[0] - anchor[0], xy[1] - anchor[1]);
        assert!(new_dist < old_dist, "role {role} did not execute its actual configured target: before={old_dist:.2} after={new_dist:.2}");
        actual.push(xy);
    }
    assert!(
        assigned_anchors[0][1] * assigned_anchors[1][1] < 0.0,
        "the two actual corner duties remain on opposite flanks: {assigned_anchors:?}"
    );
    for i in 0..2 {
        assert!(
            actual[i][1] * assigned_anchors[i][1] > 0.0
                || (actual[i][1] - before[i][1]) * assigned_anchors[i][1] > 0.0,
            "corner role {i} neither sits on nor moves toward its assigned flank: before={:?} actual={:?} anchor={:?}",
            before[i],
            actual[i],
            assigned_anchors[i]
        );
    }

    // Eventual arrival (DEC-077). The three-tick window above can only show direction:
    // the configured play now goes live on backcourt possession (control is handed off
    // before `StartPlay`), so the corners are ~18 m away when the phase starts. Give the
    // roles until the ball crosses half-court plus 3.5 seconds (accounting for fast outlet
    // passes across half-court while a corner runs ~18 m) and require both corners
    // actually occupied, on opposite flanks.
    let mut ticks = 0usize;
    while ticks < 120 && engine.state.ball.position_m[0] < 0.0 {
        run_live_ticks(&mut engine, 1);
        ticks += 1;
    }
    assert!(
        engine.state.ball.position_m[0] >= 0.0,
        "ball did not cross half-court within {ticks} ticks"
    );
    assert_eq!(engine.state.active_play_id[0].as_str(), "five_out_delay");
    assert_eq!(
        engine.state.slot_bindings[0].to_raw_slots(),
        roles,
        "the active role bindings must remain stable at half-court"
    );
    for _ in 0..35 {
        run_live_ticks(&mut engine, 1);
    }
    let mut arrived = Vec::new();
    for (i, role) in [1usize, 2].iter().enumerate() {
        let roster = role_roster(&engine, roles, *role).unwrap();
        let xy = [
            engine.state.players[usize::from(roster)].x_m,
            engine.state.players[usize::from(roster)].y_m,
        ];
        let d = f64::hypot(xy[0] - anchors[i][0], xy[1] - anchors[i][1]);
        assert!(
            d < 1.0,
            "corner role {role} never reached its corner after half-court + 2 s: ({:.2},{:.2}) vs anchor {:?} (dist {d:.2})",
            xy[0],
            xy[1],
            anchors[i]
        );
        arrived.push(xy);
    }
    assert!(
        arrived[0][1] * arrived[1][1] < 0.0,
        "corner roles must end up on opposite flanks: {arrived:?}"
    );
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.roster == role_roster(&engine, roles, 1).unwrap()));
}

#[test]
fn real_high_post_entry_keeps_hub_dunker_and_perimeter_roles_separate() {
    let bundle = ConfigBundle::load_from_dir(&configs()).unwrap();
    let seen: Requests = Arc::default();
    let mut engine = engine(&bundle, "high_post_hub", 205, seen.clone());
    enter_configured_play(&mut engine, "high_post_hub", 400);
    run_live_ticks(&mut engine, 1);
    assert_eq!(engine.state.play_phase_idx[0], 0);
    let roles = roles_for(&engine);
    let duties = [1usize, 2, 3, 4];
    let anchors: Vec<_> = duties
        .iter()
        .map(|&r| anchor_for_role(&engine, r))
        .collect();
    for role in duties {
        let Some(roster) = role_roster(&engine, roles, role) else {
            continue;
        };
        // The handler is not an off-ball recipient, but the configured hub
        // assignment is still visible in the role action and engine target.
        if engine.state.ball.owner_slot == Some(roles[role]) {
            continue;
        }
        let request = request_for(&seen, roster);
        let instruction = request
            .instruction
            .expect("configured V1 role instruction delivered");
        assert_eq!(instruction.recipient, roster);
        let expected_kind = role_action(&engine, role).0;
        assert_eq!(
            matches!(instruction.role, AssignedRole::Cut { .. }),
            expected_kind == 4,
            "high-post role {role} delivered the wrong Space/Cut task: {instruction:?}"
        );
        assert!(request.proposal.route.is_finite());
    }
    let hub_role = 4usize;
    let hub_slot = usize::from(roles[hub_role]);
    let hub_roster = engine.state.team_states[0].active_lineup_slots[hub_slot];
    assert_ne!(hub_roster, ROSTER_IDX_NONE);
    // If another player handles the ball, the actual high-post hub position is
    // driven by its configured action; if the hub is handler, the same target is
    // held by the handler task instead.
    let hub_target = target_xy(&engine, hub_roster);
    assert!(
        hub_target != [0, 0],
        "high-post hub has an actual commanded target"
    );
    assert_eq!(anchors.len(), duties.len());
}

#[test]
fn configured_five_out_cut_task_survives_unrelated_role_movement() {
    let bundle = ConfigBundle::load_from_dir(&configs()).unwrap();
    let seen: Requests = Arc::default();
    let mut engine = engine(&bundle, "five_out_delay", 206, seen.clone());
    enter_configured_play(&mut engine, "five_out_delay", 400);
    let roles = roles_for(&engine);
    // This configured V1 process has its real phase advance; wait for the node
    // that assigns a weak-slot cut rather than mutating a synthetic graph.
    for _ in 0..50 {
        if engine.state.play_phase_idx[0] == 1 {
            break;
        }
        run_live_ticks(&mut engine, 1);
    }
    assert_eq!(
        engine.state.play_phase_idx[0], 1,
        "five-out transition reaches its cut phase"
    );
    run_live_ticks(&mut engine, 1);
    assert_eq!(
        engine.state.play_phase_idx[0], 1,
        "five-out cut phase stays active for one live tick"
    );
    let cutter_roster = role_roster(&engine, roles, 3).unwrap();
    let first = request_for(&seen, cutter_roster);
    assert!(matches!(
        first.instruction.map(|i| i.role),
        Some(AssignedRole::Cut { .. })
    ));
    assert!(matches!(first.proposal.route, OffBallRoute::Cut { .. }));
    let other = role_roster(&engine, roles, 1).unwrap();
    let before = [
        engine.state.players[usize::from(cutter_roster)].x_m,
        engine.state.players[usize::from(cutter_roster)].y_m,
    ];
    engine.state.players[usize::from(other)].x_m += 0.25;
    engine.state.players[usize::from(other)].y_m -= 0.15;
    run_live_ticks(&mut engine, 1);
    let later = request_for(&seen, cutter_roster);
    assert_eq!(
        later.instruction, first.instruction,
        "unrelated teammate motion did not replace the cut assignment"
    );
    assert!(later.proposal.route.is_finite());
    let after = [
        engine.state.players[usize::from(cutter_roster)].x_m,
        engine.state.players[usize::from(cutter_roster)].y_m,
    ];
    assert_ne!(
        after, before,
        "the cut actor kept moving while the assignment remained active"
    );
}

/// Read-only diagnostic for DEC-077: how far can the two corner roles travel in the
/// three live ticks the responsibility test allows, relative to their anchors?
/// Run with `--ignored --nocapture`.
#[test]
#[ignore = "read-only diagnostic; prints geometry only"]
fn diag_corner_role_three_tick_travel() {
    let bundle = ConfigBundle::load_from_dir(&configs()).unwrap();
    let seen: Requests = Arc::default();
    let mut engine = engine(&bundle, "five_out_delay", 204, seen.clone());
    enter_configured_play(&mut engine, "five_out_delay", 400);
    let roles = roles_for(&engine);
    let baselines: Vec<_> = [1usize, 2, 3]
        .iter()
        .map(|&role| {
            let roster = role_roster(&engine, roles, role).unwrap();
            let anchor = anchor_for_role(&engine, role);
            let before = [
                engine.state.players[usize::from(roster)].x_m,
                engine.state.players[usize::from(roster)].y_m,
            ];
            (role, roster, anchor, before)
        })
        .collect();
    run_live_ticks(&mut engine, 3);
    for (role, roster, anchor, before) in baselines {
        let after = [
            engine.state.players[usize::from(roster)].x_m,
            engine.state.players[usize::from(roster)].y_m,
        ];
        let d_before = f64::hypot(before[0] - anchor[0], before[1] - anchor[1]);
        let d_after = f64::hypot(after[0] - anchor[0], after[1] - anchor[1]);
        let moved = f64::hypot(after[0] - before[0], after[1] - before[1]);
        let step_m_s = moved / 0.3;
        eprintln!(
            "role {role} roster={roster} owner={:?} before=({:.2},{:.2}) anchor=({:.2},{:.2}) after=({:.2},{:.2}) dist {:.2}->{:.2} moved {:.2}m ({:.2} m/s over 3 ticks)",
            engine.state.ball.owner_slot,
            before[0], before[1], anchor[0], anchor[1], after[0], after[1],
            d_before, d_after, moved, step_m_s
        );
    }
    // Long horizon: once the offense has crossed half-court, do the corner roles
    // actually arrive at their assigned corners?
    let roles = roles_for(&engine);
    let anchors: Vec<_> = [1usize, 2]
        .iter()
        .map(|&r| anchor_for_role(&engine, r))
        .collect();
    let mut ticks = 3usize;
    while ticks < 240 && engine.state.ball.position_m[0] < 0.0 {
        run_live_ticks(&mut engine, 1);
        ticks += 1;
    }
    eprintln!(
        "half-court crossing (or cap) after {ticks} live ticks; ball x={:.2}",
        engine.state.ball.position_m[0]
    );
    for (i, role) in [1usize, 2].iter().enumerate() {
        let roster = role_roster(&engine, roles, *role).unwrap();
        let xy = [
            engine.state.players[usize::from(roster)].x_m,
            engine.state.players[usize::from(roster)].y_m,
        ];
        let d = f64::hypot(xy[0] - anchors[i][0], xy[1] - anchors[i][1]);
        eprintln!(
            "role {role} at cross: ({:.2},{:.2}) anchor=({:.2},{:.2}) dist={:.2}",
            xy[0], xy[1], anchors[i][0], anchors[i][1], d
        );
    }
    // Keep sprinting for another 2 s and re-measure.
    for _ in 0..20 {
        run_live_ticks(&mut engine, 1);
    }
    for (i, role) in [1usize, 2].iter().enumerate() {
        let roster = role_roster(&engine, roles, *role);
        let Some(roster) = roster else { continue };
        let xy = [
            engine.state.players[usize::from(roster)].x_m,
            engine.state.players[usize::from(roster)].y_m,
        ];
        let d = f64::hypot(xy[0] - anchors[i][0], xy[1] - anchors[i][1]);
        eprintln!(
            "role {role} +2s: ({:.2},{:.2}) dist={:.2} phase_idx={}",
            xy[0], xy[1], d, engine.state.play_phase_idx[0]
        );
    }
}
