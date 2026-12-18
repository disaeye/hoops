//! L3 可供性提取单元测试与子模块零硬编码源码静态扫描。

mod wave4b2_tests {
    use super::super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::harness::{ActiveIntent, PublicCue};
    use crate::enums::{CommandSide, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;
    use hoops_spec::AttrIdx;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.play_screen_contact_ds = [0, 0];
        engine
    }

    #[test]
    fn call_screen_cue_boosts_set_screen_in_fov_and_not_outside_fov() {
        let mut engine = make_live_engine(101);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Handler (slot 0) at (5.5, 0.0), defender (slot 5) tight at (6.7, 0.0).
        // Teammate big (slot 4) at (9.5, 1.5), other teammates spaced far on wings/corners.
        let off_coords = [
            (5.5, 0.0),
            (6.0, 6.2),
            (6.0, -6.2),
            (11.8, -5.8),
            (9.5, 1.5),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
        }
        let def_coords = [
            (6.7, 0.0),
            (7.5, 5.5),
            (7.5, -5.5),
            (11.2, -5.0),
            (10.5, 1.5),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = core::f64::consts::PI;
        }
        // Make slot 4 a capable big screener.
        let big_rank = usize::from(h[4]) % 15;
        engine.teams[0].players[big_rank].physical.height_cm = 211.0;
        engine.teams[0].players[big_rank].physical.weight_kg = 112.0;
        engine.teams[0].players[big_rank].attributes[AttrIdx::Strength] = 88;

        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.5, 0.0, 1.0];

        // Baseline: handler holds (no CallScreen), slot 4 faces handler -> observe baseline SetScreen EV.
        engine.state.players[usize::from(h[4])].facing_rad = core::f64::consts::PI;
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let base_set = engine.extract_affordances(4, 0, 1);
        let base_screen = base_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("baseline SetScreen affordance should exist");
        let base_ev = base_screen.expected_value;

        // Case A: Handler broadcasts CallScreen targeting slot 4, slot 4 faces handler (IN FOV).
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::CallScreen,
            target_slot: 4,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::CallScreen as u8
        );
        let in_fov_set = engine.extract_affordances(4, 0, 1);
        let in_fov_screen = in_fov_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("in-FOV SetScreen affordance should exist");
        assert!(
            in_fov_screen.expected_value > base_ev + 0.25,
            "CallScreen inside FOV must boost SetScreen EV: in_fov={} vs base={}",
            in_fov_screen.expected_value,
            base_ev
        );

        // Case B: Reset fresh belief and turn slot 4 AWAY from handler (OUTSIDE FOV).
        // Handler is still calling CallScreen, but slot 4 cannot see the gesture -> NO boost!
        engine.player_harnesses[4].belief.last_update_tick = 0;
        engine.state.players[usize::from(h[4])].facing_rad = 0.0; // facing away (+x)
        engine.state.sim_tick = 3;
        engine.update_all_player_beliefs();
        assert!(!engine.player_harnesses[4].belief.actors[0].visible);
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::None as u8
        );
        let out_fov_set = engine.extract_affordances(4, 0, 1);
        let out_fov_screen = out_fov_set
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::SetScreen)
            .expect("out-of-FOV baseline SetScreen should still exist without boost");
        assert!(
            (out_fov_screen.expected_value - base_ev).abs() < 1.0e-5,
            "CallScreen outside FOV must NOT boost SetScreen EV: out_fov={} vs base={}",
            out_fov_screen.expected_value,
            base_ev
        );
    }

    #[test]
    fn defender_reacts_symmetrically_to_observed_call_screen_and_slip_or_roll() {
        let mut engine = make_live_engine(102);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Place handler (slot 0) at (5.5, 0.0), screener (slot 4) at (8.5, 1.0),
        // screener's defender (slot 9, matchup -> pos 4) at (10.2, 1.0) facing toward ball (-x = PI).
        let off_coords = [
            (5.5, 0.0),
            (6.0, 6.2),
            (6.0, -6.2),
            (11.8, -5.8),
            (8.5, 1.0),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        let def_coords = [
            (6.7, 0.0),
            (7.5, 5.5),
            (7.5, -5.5),
            (11.2, -5.0),
            (10.2, 2.2),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = core::f64::consts::PI;
        }
        engine.state.defense_plans[1].matchups_mut()[4] = 4;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.5, 0.0, 1.0];

        // Baseline: handler holds (no CallScreen, handler dist rim > 5.2m) -> defender 9 has no HelpRim/StuntRecover.
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Hold,
            target_slot: 0xFF,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let base_def = engine.extract_affordances(9, 0, 1);
        assert!(
            !base_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::HelpRim),
            "baseline perimeter hold should not trigger HelpRim for screener defender"
        );

        // Handler visibly signals CallScreen targeting slot 4 -> defender 9 sees it in FOV and elevates HelpRim/StuntRecover readiness.
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::CallScreen,
            target_slot: 4,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();
        assert_eq!(
            engine.player_harnesses[9].belief.actors[0].signal_cue,
            PublicCue::CallScreen as u8
        );
        let cue_def = engine.extract_affordances(9, 0, 1);
        assert!(
            cue_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::HelpRim),
            "screener defender observing CallScreen must evaluate HelpRim/Drop readiness"
        );
        assert!(
            cue_def
                .as_slice()
                .iter()
                .any(|a| a.kind == IntentKind::StuntRecover),
            "screener defender observing CallScreen must evaluate StuntRecover/Hedge readiness"
        );
    }
}

mod wave_a_tests {
    use super::super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::policy;
    use crate::enums::{BallState, CommandSide, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;
    use hoops_spec::AttrIdx;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.shot_clock_ds = Some(180);
        engine.state.play_screen_contact_ds = [0, 0];
        engine
    }

    #[test]
    fn open_under_rim_picks_shoot_over_3pt_pass_and_corridor_contest_triggers_kickout() {
        let mut engine = make_live_engine(201);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // Give handler solid layup, teammate 1 elite 3PT in wide-open corner
        let h0_rank = usize::from(h[0]) % 15;
        let h1_rank = usize::from(h[1]) % 15;
        engine.teams[0].players[h0_rank].attributes[AttrIdx::Layup] = 84;
        engine.teams[0].players[h0_rank].tendencies.pass_vs_shoot = 0.50;
        engine.teams[0].players[h0_rank].tendencies.drive_vs_pullup = 0.50;
        engine.teams[0].players[h1_rank].attributes[AttrIdx::ThreePoint] = 92;

        // Handler under the rim (1.6m from rim); open 3PT shooter in corner
        let handler_xy = (rim_xy.0 - attack_dir * 1.6, 0.2);
        let off_coords = [
            handler_xy,
            (rim_xy.0 - attack_dir * 1.4, -6.5), // wide-open 3PT corner shooter
            (rim_xy.0 - attack_dir * 7.6, 4.5),
            (rim_xy.0 - attack_dir * 7.8, -3.8),
            (rim_xy.0 - attack_dir * 6.5, 5.8),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(h[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
            pl.action_state = PlayerActionState::Idle;
        }
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.1];

        // Case A: Defender is BEHIND the shooter (chasedown, within 2.8m of rim but NOT in finish corridor!)
        // Under radial-only rim_protectors + Pass bonus inflation, this used to wrongly pass out to 3PT.
        let def_behind = [
            (handler_xy.0 - attack_dir * 1.1, 0.4), // trailing BEHIND shooter, ~2.7m from rim
            (rim_xy.0 - attack_dir * 5.2, -3.5),
            (rim_xy.0 - attack_dir * 7.2, 4.0),
            (rim_xy.0 - attack_dir * 7.4, -3.2),
            (rim_xy.0 - attack_dir * 5.8, 4.8),
        ];
        for (i, &(x, y)) in def_behind.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(a[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        engine.state.sim_tick = 10;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_open = engine.extract_affordances(0, 0, 1);
        let shoot_open = aff_open
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Shoot)
            .expect("Shoot affordance must exist");
        let pass_open = aff_open
            .as_slice()
            .iter()
            .filter(|c| c.kind == IntentKind::Pass)
            .max_by(|a, b| policy::affordance_utility(a).total_cmp(&policy::affordance_utility(b)))
            .expect("Pass affordance must exist");
        let u_shoot_open = policy::affordance_utility(shoot_open);
        let u_pass_open = policy::affordance_utility(pass_open);
        assert!(
            u_shoot_open > u_pass_open + 0.10,
            "open under-rim Shoot ({u_shoot_open:.3}) must decisively beat perimeter 3PT Pass ({u_pass_open:.3}) when defender is behind shooter"
        );

        // Case B: Two directional rim protectors collapse directly INTO the finish corridor in front of shooter
        engine.state.players[usize::from(a[0])].x_m = rim_xy.0 - attack_dir * 0.75;
        engine.state.players[usize::from(a[0])].y_m = 0.15;
        engine.state.players[usize::from(a[1])].x_m = rim_xy.0 - attack_dir * 0.95;
        engine.state.players[usize::from(a[1])].y_m = 0.45;
        engine.state.sim_tick = 11;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_contested = engine.extract_affordances(0, 0, 1);
        let shoot_cont = aff_contested
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Shoot)
            .expect("Shoot affordance must exist");
        let pass_cont = aff_contested
            .as_slice()
            .iter()
            .filter(|c| c.kind == IntentKind::Pass)
            .max_by(|a, b| policy::affordance_utility(a).total_cmp(&policy::affordance_utility(b)))
            .expect("Pass affordance must exist");
        let u_shoot_cont = policy::affordance_utility(shoot_cont);
        let u_pass_cont = policy::affordance_utility(pass_cont);
        assert!(
            u_pass_cont > u_shoot_cont,
            "directional rim-corridor contest must make kickout Pass ({u_pass_cont:.3}) beat contested Shoot ({u_shoot_cont:.3}) on pure EPV"
        );
    }

    #[test]
    fn set_halfcourt_logo_handler_advances_dribble_instead_of_premature_logo_pass() {
        let mut engine = make_live_engine(202);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // Handler at logo (~11.5m from rim), set half-court defense already back in frontcourt
        let handler_xy = (rim_xy.0 - attack_dir * 11.5, 0.3);
        let off_coords = [
            handler_xy,
            (rim_xy.0 - attack_dir * 6.8, 5.2),
            (rim_xy.0 - attack_dir * 6.8, -5.2),
            (rim_xy.0 - attack_dir * 2.0, 6.4),
            (rim_xy.0 - attack_dir * 2.0, -6.4),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(h[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        // All 5 defenders set in frontcourt guarding their matchups
        let def_coords = [
            (rim_xy.0 - attack_dir * 8.2, 0.2), // primary defender waiting at top of arc
            (rim_xy.0 - attack_dir * 6.0, 4.4),
            (rim_xy.0 - attack_dir * 6.0, -4.4),
            (rim_xy.0 - attack_dir * 2.2, 5.1),
            (rim_xy.0 - attack_dir * 2.2, -5.1),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let pl = &mut engine.state.players[usize::from(a[i])];
            pl.x_m = x;
            pl.y_m = y;
            pl.vx_m_s = 0.0;
            pl.vy_m_s = 0.0;
        }
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.1];
        engine.state.sim_tick = 15;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.player_harnesses[0].next_decision_tick = 0;
        engine.update_all_player_beliefs();
        engine.decide_player_intent(0, 0, 1);

        let intent = engine.player_harnesses[0].intent;
        assert_eq!(
            intent.kind,
            IntentKind::Hold,
            "logo handler against set defense must use controlled Hold dribble (not explosive Drive or premature Pass) into initiation zone, got {:?}",
            intent.kind
        );
        let target_dist_rim = libm::hypot(
            rim_xy.0 - intent.target_xy[0],
            rim_xy.1 - intent.target_xy[1],
        );
        assert!(
            (6.5..=8.8).contains(&target_dist_rim),
            "logo handler controlled Hold target must land in initiation zone (~7.0-8.5m from rim), got {target_dist_rim:.2}m"
        );
    }

    #[test]
    fn defensive_shell_prevents_multiple_defenders_chasing_guarded_pass_or_collapsing() {
        let mut engine = make_live_engine(203);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // 5-out formation: handler on right wing (+y), pass flying to guarded strong-side corner
        let off_coords = [
            (rim_xy.0 - attack_dir * 6.5, 4.5),  // 0: passer (right wing)
            (rim_xy.0 - attack_dir * 1.8, 6.2),  // 1: strong-side corner (receiver)
            (rim_xy.0 - attack_dir * 7.2, -1.6), // 2: weak-side slot
            (rim_xy.0 - attack_dir * 5.8, -5.6), // 3: weak-side wing
            (rim_xy.0 - attack_dir * 1.8, -6.2), // 4: weak-side corner
        ];
        // Defender 1 (slot 6) is ALREADY tightly guarding receiver 1 (1.1m away)!
        let def_coords = [
            (rim_xy.0 - attack_dir * 5.6, 3.8),  // 5: OnBall
            (rim_xy.0 - attack_dir * 2.1, 5.15), // 6: StrongSideDeny (already 1.09m from receiver 1!)
            (rim_xy.0 - attack_dir * 6.0, -1.2), // 7: NailHelper
            (rim_xy.0 - attack_dir * 4.9, -4.5), // 8: WeakSidePerimeter
            (rim_xy.0 - attack_dir * 2.4, -4.4), // 9: LowMan
        ];
        for i in 0..5 {
            engine.state.players[usize::from(h[i])].x_m = off_coords[i].0;
            engine.state.players[usize::from(h[i])].y_m = off_coords[i].1;
            engine.state.players[usize::from(a[i])].x_m = def_coords[i].0;
            engine.state.players[usize::from(a[i])].y_m = def_coords[i].1;
        }
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];

        // Part A: Midair pass flying to ALREADY-GUARDED receiver 1 -> NO non-responsible defender chases it!
        engine.state.ball.ball_state = BallState::PassFlight;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [rim_xy.0 - attack_dir * 4.5, 5.2, 1.4];
        engine.state.ball.velocity_m_s = [attack_dir * 7.5, 2.8, 0.0];
        engine.state.sim_tick = 20;
        engine.update_all_player_beliefs();

        for d_slot in [5usize, 7, 8, 9] {
            let aff = engine.extract_affordances(d_slot, 0, 1);
            assert!(
                !aff.as_slice().iter().any(|c| c.kind == IntentKind::RotateCloseout),
                "non-responsible defender slot {d_slot} must NOT chase midair pass to an already-guarded receiver"
            );
        }

        // Part B: Perimeter hold/drive at 7.5m -> StrongSideDeny (slot 6) and WeakSidePerimeter (slot 8)
        // must NOT collapse into HelpRim!
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [off_coords[0].0, off_coords[0].1, 1.1];
        engine.state.players[usize::from(h[0])].action_state = PlayerActionState::Drive;
        engine.state.sim_tick = 21;
        for d_slot in 5..10 {
            engine.player_harnesses[d_slot].belief.last_update_tick = 0;
        }
        engine.update_all_player_beliefs();

        for d_slot in [6usize, 8] {
            let aff = engine.extract_affordances(d_slot, 0, 1);
            assert!(
                !aff.as_slice().iter().any(|c| c.kind == IntentKind::HelpRim),
                "perimeter shell defender slot {d_slot} must NOT collapse into HelpRim on a 7.9m wing drive"
            );
        }
    }
}

mod modularity_guard_tests {
    fn strip_rust_comments(src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        let bytes = src.as_bytes();
        let mut i = 0;
        let mut block_depth = 0usize;
        let mut in_line_comment = false;
        while i < bytes.len() {
            if in_line_comment {
                if bytes[i] == b'\n' {
                    in_line_comment = false;
                    out.push('\n');
                }
                i += 1;
            } else if block_depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    block_depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    block_depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                in_line_comment = true;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth = 1;
                i += 2;
            } else {
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }

    #[test]
    fn affordance_submodules_keep_zero_hardcoding_invariants() {
        let sources = [
            ("shared.rs", include_str!("shared.rs")),
            ("on_ball.rs", include_str!("on_ball.rs")),
            ("off_ball.rs", include_str!("off_ball.rs")),
            ("defense.rs", include_str!("defense.rs")),
        ];
        for (name, raw) in sources {
            let clean = strip_rust_comments(raw);
            for forbidden in [
                "match slot % 5",
                "slot % 5 >= 3",
                "!self.state.ball_in_frontcourt",
                "!in_frontcourt",
                "&& self.state.ball_in_frontcourt",
                "elapsed_ticks >= 6",
                "elapsed_ticks >= 10",
            ] {
                assert!(
                    !clean.contains(forbidden),
                    "affordance/{name} must not contain hardcoded pattern: {forbidden}"
                );
            }
        }
    }
}
