//! DEC-039: a screen release is routed through the actor's bound strict policy.
use crate::engine::*;
use crate::execution_hooks::{self, DecisionPoint, PersonalScope, TeamSide};
use crate::intent::OffBallRoute;
use crate::model::VecSimSink;
use crate::offball::{local_spacing, StrictOffBallObservation};
use crate::perception::{project_player_observation, AssignedRole, CoachInstruction, PlayerMemory};
use crate::screen_intent::{OwnScreenFacts, ScreenStage};
use std::sync::{Arc, Mutex};

use crate::test_common as common;

const SCREENER_ROLE: usize = 1;
const BENEFICIARY_ROLE: usize = 0;
#[derive(Debug, Clone)]
struct Seen {
    roster: u8,
    observation: StrictOffBallObservation,
    candidates: Vec<crate::intent::OffBallMoveIntent>,
    proposal: OffBallRoute,
    control: Option<(u8, [f64; 2])>,
}

type SeenLog = Arc<Mutex<Vec<Seen>>>;

fn policies(seen: SeenLog, route: OffBallRoute) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::AssignRoles, _>("identity_roles", |_, _| {
            Ok(Some([0, 1, 2, 3, 4]))
        })
        .unwrap();
    registry
        .register::<execution_hooks::StrictOffBall, _>("choose_release", move |request, _| {
            let release_intent = crate::intent::OffBallMoveIntent {
                route,
                commit_ticks: 10,
            };
            let proposal = if request.candidates.contains(&release_intent) {
                release_intent
            } else {
                local_spacing(request.observation)
            };
            seen.lock().unwrap().push(Seen {
                roster: request.observation.player.own.roster,
                observation: request.observation.clone(),
                candidates: request.candidates.to_vec(),
                proposal: proposal.route,
                control: matches!(
                    request
                        .observation
                        .player
                        .instruction
                        .map(|instruction| instruction.role),
                    Some(AssignedRole::Screen { .. })
                )
                .then(|| {
                    (
                        request.observation.player.own.roster,
                        [
                            request.observation.player.own.position_m[0],
                            request.observation.player.own.position_m[1],
                        ],
                    )
                }),
            });
            Ok(Some(proposal))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::AssignRoles::ID,
            "identity_roles",
        )
        .unwrap();
    policies
        .bind_personal(
            TeamSide::Home,
            execution_hooks::DecisionPointId::StrictOffBall,
            PersonalScope::RosterRank(1),
            "choose_release",
        )
        .unwrap();
    policies
}

fn spec() -> MatchInitSpecV2 {
    let mut spec = common::make_init_spec(42);
    let mut node = common::make_graph_node(0, 60, None, &[]);
    for (role, action) in node.actions.iter_mut().enumerate() {
        *action = if role == BENEFICIARY_ROLE {
            common::make_graph_action(PlayActionKindV2::DribbleHold, 4, 0, 0, 0.9)
        } else if role == SCREENER_ROLE {
            common::make_graph_action(PlayActionKindV2::SetScreen, 4, 0, 0, 0.9)
        } else {
            common::make_graph_action(PlayActionKindV2::SpaceAnchor, 4, 0, 0, 0.9)
        };
    }
    spec.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: spec.playbooks[0].play_id,
        initial_node: 0,
        nodes: vec![node],
        edges: Vec::new(),
    });
    spec
}

fn make_scene(route: OffBallRoute, seen: SeenLog) -> (SimulationEngine, VecSimSink, u8) {
    let spec = spec();
    let mut sink = VecSimSink::default();
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen, route)).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(120));
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine.state.transition_window_ds[0] = 0;

    let home = engine.state.team_states[0].active_lineup_slots;
    let away = engine.state.team_states[1].active_lineup_slots;
    for (slot, &r) in home.iter().enumerate() {
        let p = &mut engine.state.players[usize::from(r)];
        p.x_m = 2.0 + slot as f64 * 2.0;
        p.y_m = -4.0 + slot as f64 * 2.0;
        p.z_m = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.action_state = if slot == BENEFICIARY_ROLE {
            PlayerActionState::Dribble
        } else {
            PlayerActionState::Idle
        };
        p.footwork.dribble_status = if slot == BENEFICIARY_ROLE {
            DribbleStatus::Dribbling
        } else {
            DribbleStatus::None
        };
    }
    for (slot, &r) in away.iter().enumerate() {
        let p = &mut engine.state.players[usize::from(r)];
        p.x_m = 9.0 + slot as f64 * 1.5;
        p.y_m = 4.0 + slot as f64 * 1.2;
        p.z_m = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.action_state = PlayerActionState::Idle;
    }
    let handler = usize::from(home[BENEFICIARY_ROLE]);
    let screener = usize::from(home[SCREENER_ROLE]);
    engine.state.players[handler].x_m = 6.9;
    engine.state.players[handler].y_m = 0.0;
    engine.state.players[handler].facing_rad = 0.0;
    engine.state.players[screener].x_m = 4.9;
    engine.state.players[screener].y_m = 0.9;
    engine.state.players[screener].facing_rad = 0.0;
    engine.state.ball.position_m = [3.0, 0.0, 1.1];
    (engine, sink, home[SCREENER_ROLE])
}

fn prepare_release(engine: &mut SimulationEngine, screener: u8) {
    let instruction = CoachInstruction {
        recipient: screener,
        sent_tick: engine.state.sim_tick,
        expires_at_tick: engine.state.sim_tick + 25,
        role: AssignedRole::Screen {
            anchor_m: [4.9, 0.9],
            beneficiary: 0,
        },
    };
    engine.state.players[usize::from(screener)].action_state = PlayerActionState::SetScreen;
    engine.state.players[usize::from(screener)].x_m = 4.9;
    engine.state.players[usize::from(screener)].y_m = 0.9;
    let beneficiary = engine.state.team_states[0].active_lineup_slots[BENEFICIARY_ROLE];
    engine.state.players[usize::from(beneficiary)].x_m = 6.9;
    engine.state.players[usize::from(beneficiary)].y_m = 0.9;
    engine.state.sim_tick = 1;

    let mut memory = PlayerMemory::default();
    let view = project_player_observation(&engine.state, screener, &mut memory, Some(instruction))
        .expect("the screener has a personal observation");
    let actor = engine
        .intent
        .strict_policy
        .get_or_insert_with(Box::default)
        .actors[usize::from(screener)]
    .get_or_insert_with(Box::default);
    actor.assignment = Some(instruction);
    assert_eq!(
        actor.screen.advance(
            &view,
            OwnScreenFacts {
                planted: true,
                felt_contact: true,
                forced_exit: false,
            }
        ),
        Some(crate::screen_intent::ScreenDirective::Hold)
    );
    assert_eq!(actor.screen.stage(), Some(ScreenStage::Engaged));
    engine.state.players[usize::from(beneficiary)].x_m = 7.6;
    engine.state.ball.position_m = [7.6, 0.9, 1.1];
    engine.state.sim_tick += 1;
}

fn run_release_policy(route: OffBallRoute) -> (OffBallRoute, Seen) {
    let seen: SeenLog = Arc::default();
    let (mut engine, mut sink, screener) = make_scene(route, seen.clone());
    prepare_release(&mut engine, screener);
    engine.step(&mut sink);

    let actor = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(screener)]
        .as_ref()
        .unwrap();
    let active = actor.movement.active().expect("released route is accepted");
    assert_eq!(active.accepted_at_tick, engine.state.sim_tick - 1);
    assert_eq!(actor.screen.stage(), Some(ScreenStage::Released));
    let release_request = seen
        .lock()
        .unwrap()
        .iter()
        .find(|entry| entry.roster == screener && !entry.candidates.is_empty())
        .cloned()
        .expect("screener policy called for the screen release");
    assert!(matches!(
        release_request
            .observation
            .player
            .instruction
            .map(|i| i.role),
        Some(AssignedRole::Screen { beneficiary: 0, .. })
    ));
    assert_eq!(release_request.observation.own_intent, None);
    assert_eq!(release_request.observation.own_transition_lane, None);
    assert!(release_request.control.is_some());
    assert!(matches!(
        release_request.observation.player.instruction.map(|instruction| instruction.role),
        Some(AssignedRole::Screen { beneficiary, .. }) if beneficiary == engine.state.team_states[0].active_lineup_slots[BENEFICIARY_ROLE]
    ));
    assert_eq!(release_request.proposal, route);
    assert_eq!(active.route, route);
    (active.route, release_request)
}

#[test]
fn restored_release_preserves_terminal_state_and_accepted_route() {
    let seen: SeenLog = Arc::default();
    let (mut engine, mut sink, screener) = make_scene(OffBallRoute::PopOut, seen);
    prepare_release(&mut engine, screener);
    engine.step(&mut sink);
    engine.pending_audit.clear_for_next_tick();

    let anchor = crate::slice::ReplayBoundary::restore_position(
        &engine.state,
        engine.state.quarter,
        crate::slice::ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let bytes = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let checkpoint = crate::SliceCheckpointV3::decode(&bytes).unwrap();
    let restored = SimulationEngine::from_slice_checkpoint(
        &spec(),
        &checkpoint,
        policies(Arc::default(), OffBallRoute::PopOut),
    )
    .unwrap();
    let actor = restored.intent.strict_policy.as_ref().unwrap().actors[usize::from(screener)]
        .as_ref()
        .unwrap();
    assert_eq!(actor.screen.stage(), Some(ScreenStage::Released));
    assert!(actor.movement.active().is_some());
}

#[test]
fn a_bound_policy_selects_among_legal_routes_after_visible_screen_release() {
    let (roll_choice, roll_request) = run_release_policy(OffBallRoute::GortatRoute);
    let (pop_choice, pop_request) = run_release_policy(OffBallRoute::PopOut);

    assert_eq!(roll_choice, OffBallRoute::GortatRoute);
    assert_eq!(pop_choice, OffBallRoute::PopOut);
    assert_ne!(
        roll_choice, pop_choice,
        "same committed facts admit distinct policy choices"
    );
    assert_eq!(roll_request.observation, pop_request.observation);
    assert_eq!(roll_request.candidates, pop_request.candidates);
    let routes: Vec<_> = roll_request
        .candidates
        .iter()
        .map(|candidate| candidate.route)
        .collect();
    assert_eq!(
        routes,
        [
            OffBallRoute::RollToRim,
            OffBallRoute::ShortRoll,
            OffBallRoute::PopOut,
            OffBallRoute::Slip,
            OffBallRoute::GortatRoute,
        ]
    );
}
