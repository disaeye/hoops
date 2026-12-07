mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::state::RoleBindings;
use hoops_core::tactics::assign_playbook_roles;
use hoops_core::*;

/// Legacy replay tick 765 provides the geometry and the actual handler: away
/// White, global slot 6; the next scripted assignment is a weak corner spacer.
fn white_766(graph: bool, paint_urgent: bool) -> (SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec_with_ruleset(76, RuleSet::nba_default(), "h", "a", 12);
    let pool: Vec<_> = (0..5u8)
        .map(|p| (p, &spec.away_team.players[usize::from(p)]))
        .collect();
    let bindings = assign_playbook_roles(&spec.playbooks[0], &pool);
    let owner_role = bindings.iter().position(|&p| p == 1).unwrap();
    let creator_role = if owner_role == 0 { 1 } else { 0 };
    let a = (0, 1, 2, 0, 0.0, 0.0, 0.82);
    let mut next = [a; 5];
    next[creator_role] = (1, 5, 1, 4, 0.5, 0.0, 0.96);
    let id = spec.playbooks[0].play_id;
    let previous = spec.playbooks[0].phases[0];
    spec.playbooks[0].phases[0] = CompiledPlayPhase {
        max_duration_ds: 30,
        exit_trigger_kind: PhaseExitTriggerKind::TimerFallbackOnly,
        exit_target_role: creator_role as u8,
        exit_fallback_ds: 24,
        ..previous
    };
    spec.playbooks[0].phases.push(CompiledPlayPhase {
        actions: next,
        exit_target_role: creator_role as u8,
        exit_trigger_kind: PhaseExitTriggerKind::OnPassCompleted,
        ..previous
    });
    if graph {
        let map = |a: (u8, u8, u8, u8, f64, f64, f64)| CompiledActionV2 {
            action_kind: PlayActionKindV2::from_u8(a.0).unwrap(),
            anchor_kind: a.1,
            side_tag: a.2,
            target_role: a.3,
            dx_m: a.4,
            dy_m: a.5,
            tempo: a.6,
            screen_angle_rad: 0.0,
            cut_kind: 0,
        };
        let graph = CompiledPlaybookGraphV2 {
            play_id: id,
            initial_node: 0,
            nodes: vec![
                CompiledPlayNodeV2 {
                    node_id: 0,
                    actions: previous.actions.map(map),
                    max_duration_ds: 24,
                    fallback_node: Some(1),
                },
                CompiledPlayNodeV2 {
                    node_id: 1,
                    actions: next.map(map),
                    max_duration_ds: 40,
                    fallback_node: None,
                },
            ],
            edges: vec![],
        };
        graph.validate().unwrap();
        spec.playbook_graphs.push(graph);
    }
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
    e.state.sim_tick = 766;
    e.state.game_phase = GamePhase::LiveBall;
    e.state.possession_side = Some(CommandSide::Away);
    e.state.ball_in_frontcourt = true;
    e.state.ball.owner_slot = Some(6);
    e.state.ball.last_team_control_side = Some(CommandSide::Away);
    e.state.ball.ball_state = BallState::Dribble;
    e.state.ball.position_m = [-12.382, -3.596, 1.079];
    e.state.active_play_id[1] = id;
    e.state.play_phase_idx[1] = 0;
    e.state.play_phase_elapsed_ds[1] = 23;
    e.state.slot_bindings[1] = RoleBindings::from_raw_slots(bindings);
    set_clocks_exact_ds(&mut e.state, 6451, Some(167));
    e.state.game_clock_running = true;
    e.state.shot_clock_running = true;
    let xy = [
        (-12.262, -2.392),
        (-12.886, -4.583),
        (-12.552, 2.999),
        (-9.020, 4.132),
        (-13.525, -2.292),
        (-10.008, -3.006),
        (-12.348, -3.874),
        (-7.738, 6.519),
        (-12.782, 4.918),
        (-13.941, -2.696),
    ];
    for (slot, (x, y)) in xy.into_iter().enumerate() {
        let r = e.state.team_states[slot / 5].active_lineup_slots[slot % 5] as usize;
        let p = &mut e.state.players[r];
        p.x_m = x;
        p.y_m = y;
    }
    let white = &mut e.state.players[16];
    white.vx_m_s = 2.5;
    white.vy_m_s = 3.6;
    white.action_state = PlayerActionState::Dribble;
    white.footwork.dribble_status = DribbleStatus::Dribbling;
    white.paint_timer_ds = if paint_urgent { 17 } else { 0 };
    (e, sink)
}

#[test]
fn owner_is_not_sent_to_the_offball_corner_after_the_766_handoff() {
    for graph in [false, true] {
        let (mut e, mut sink) = white_766(graph, false);
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(e.state.play_phase_idx[1], 1);
        assert_eq!(e.state.ball.owner_slot, Some(6));
        let audit = sink.audits.last().unwrap().play_handoff.unwrap();
        assert_eq!(
            (audit.from_phase, audit.to_phase, audit.handler_roster),
            (0, 1, 16)
        );
        assert!(matches!(
            audit.mode,
            PlayHandoffMode::Release | PlayHandoffMode::ShortReset
        ));
        let target = e.last_debug_frame.player_debug[6];
        assert!(
            target.target_y_cm > -535,
            "still commanded toward the old corner: {target:?}"
        );
        assert!(
            target.target_x_cm < -135,
            "must not send controlled ball into backcourt"
        );
    }
}

#[test]
fn planned_handler_can_continue_while_an_open_creator_offers_a_short_reset() {
    for graph in [false, true] {
        let (mut e, mut sink) = white_766(graph, false);
        // Move only the creator into a clean short outlet and leave the actual owner unchanged.
        let role = e.state.slot_bindings[1].role_for_slot(1).unwrap();
        let creator_role = if role == 0 { 1 } else { 0 };
        let creator_pos = e.state.slot_bindings[1]
            .slot_for_role(creator_role)
            .unwrap();
        let creator = usize::from(e.state.team_states[1].active_lineup_slots[creator_pos]);
        e.state.players[creator].x_m = -9.5;
        e.state.players[creator].y_m = -4.2;
        for (p, &r) in e.state.team_states[0]
            .active_lineup_slots
            .iter()
            .enumerate()
        {
            e.state.players[usize::from(r)].x_m = -3.0;
            e.state.players[usize::from(r)].y_m = -6.0 + 2.5 * p as f64;
        }
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let reset = sink.audits.last().unwrap().play_handoff.unwrap();
        assert_eq!(reset.mode, PlayHandoffMode::ShortReset);
        assert_eq!(reset.outlet_slot, Some((5 + creator_pos) as u8));
        assert_eq!(e.state.ball.owner_slot, Some(6));

        let (mut e, mut sink) = white_766(graph, false);
        e.state.ball.owner_slot = Some((5 + creator_pos) as u8);
        e.state.players[creator].x_m = -6.0;
        e.state.players[creator].y_m = 2.0;
        e.state.ball.position_m = [-6.0, 2.0, 1.08];
        e.state.players[creator].footwork.dribble_status = DribbleStatus::Dribbling;
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let audit = sink.audits.last().unwrap().play_handoff.unwrap();
        assert_eq!(audit.mode, PlayHandoffMode::Continue);
        assert_eq!(audit.handler_roster, creator as u8);
    }
}

#[test]
fn blocked_or_backcourt_creator_releases_the_actual_handler() {
    for graph in [false, true] {
        let (mut e, mut sink) = white_766(graph, false);
        let role = e.state.slot_bindings[1].role_for_slot(1).unwrap();
        let creator_role = if role == 0 { 1 } else { 0 };
        let pos = e.state.slot_bindings[1]
            .slot_for_role(creator_role)
            .unwrap();
        let r = usize::from(e.state.team_states[1].active_lineup_slots[pos]);
        e.state.players[r].x_m = 0.5;
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let audit = sink.audits.last().unwrap().play_handoff.unwrap();
        assert_eq!(audit.mode, PlayHandoffMode::Release);
        assert!(audit.outlet_slot.is_none());
        assert!(e.last_debug_frame.player_debug[6].target_x_cm < -135);
        assert_eq!(e.state.ball.owner_slot, Some(6));
    }
}

#[test]
fn paint_exit_overrides_the_handoff_target() {
    let (mut e, mut sink) = white_766(false, true);
    let white = &mut e.state.players[16];
    white.x_m = -11.1;
    white.y_m = -1.9;
    white.vx_m_s = 0.0;
    white.vy_m_s = 0.0;
    e.state.ball.position_m = [-11.1, -1.9, 1.0];
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    let t = e.last_debug_frame.player_debug[6];
    assert!(
        !e.geom.is_in_paint(
            f64::from(t.target_x_cm) / 100.0,
            f64::from(t.target_y_cm) / 100.0,
            -1.0,
            0.0
        ),
        "{t:?}"
    );
}
