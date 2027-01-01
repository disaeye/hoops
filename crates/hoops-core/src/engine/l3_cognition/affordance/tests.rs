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

        // Case B: Turn slot 4 AWAY from handler (OUTSIDE visual FOV) but still within 16m audio radius:
        // M57 Court Audio Call channel delivers teammate vocal CallScreen even when facing away!
        engine.player_harnesses[4].belief.last_update_tick = 0;
        engine.state.players[usize::from(h[4])].facing_rad = 0.0; // facing away (+x)
        engine.state.sim_tick = 3;
        engine.update_all_player_beliefs();
        assert!(!engine.player_harnesses[4].belief.actors[0].visible);
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::CallScreen as u8
        );
        // Case C: Move handler beyond 16m hearing radius while slot 4 faces away -> neither visual nor audio!
        engine.player_harnesses[4].belief.last_update_tick = 0;
        engine.state.players[usize::from(h[0])].x_m = -9.0;
        engine.state.sim_tick = 4;
        engine.update_all_player_beliefs();
        assert!(!engine.player_harnesses[4].belief.actors[0].visible);
        assert_eq!(
            engine.player_harnesses[4].belief.actors[0].signal_cue,
            PublicCue::None as u8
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
        engine.state.ball.ball_state = crate::enums::BallState::Held;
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
        engine.state.ball.ball_state = crate::enums::BallState::Held;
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
        engine.state.ball.ball_state = crate::enums::BallState::Held;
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

mod m8_architecture_tests {
    use super::super::shared::eval_belief_shot_epv;
    use super::super::*;
    use crate::config_ir::RuleSet;
    use crate::enums::{CommandSide, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;
    use crate::OffensiveRole;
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
        engine
    }

    #[test]
    fn eval_belief_shot_epv_reflects_contest_and_catch_and_shoot_imbalance() {
        let mut engine = make_live_engine(801);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Place shooter (slot 0) on the 3PT arc facing the rim; defender (slot 5) either far or tight.
        let shooter_xy = [5.8, 0.0];
        engine.state.players[usize::from(h[0])].x_m = shooter_xy[0];
        engine.state.players[usize::from(h[0])].y_m = shooter_xy[1];
        engine.state.players[usize::from(h[0])].facing_rad = 0.0;
        let shooter_rank = usize::from(h[0]) % 15;
        engine.teams[0].players[shooter_rank].attributes[AttrIdx::ThreePoint] = 95;

        // Far defender (wide open)
        for (i, &def_r) in a.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(def_r)];
            p.x_m = 10.5;
            p.y_m = -4.0 + i as f64 * 2.0;
        }
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let snap = &engine.teams[0].players[shooter_rank];

        let open_cs = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            shooter_xy,
            [0.0, 0.0],
            0.0,
            1.0,
            true,
            false,
            0.34,
            0.0,
            0.0,
            0.25,
            false,
        );
        let moving_pullup = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            shooter_xy,
            [4.5, 2.5],
            1.2,
            1.0,
            false,
            false,
            0.34,
            0.0,
            0.0,
            0.0,
            false,
        );
        assert!(
            open_cs.epv_pts > moving_pullup.epv_pts + 0.08,
            "planted open C&S 3PT EPV ({:.3}) must exceed off-balance moving pullup ({:.3})",
            open_cs.epv_pts,
            moving_pullup.epv_pts
        );

        // Now move primary defender tight onto shooter -> EPV must drop sharply
        engine.state.players[usize::from(a[0])].x_m = shooter_xy[0] + 0.85;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();
        let snap = &engine.teams[0].players[shooter_rank];
        let contested_cs = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            shooter_xy,
            [0.0, 0.0],
            0.0,
            1.0,
            true,
            false,
            0.34,
            0.0,
            0.0,
            0.25,
            false,
        );
        assert!(
            open_cs.epv_pts > contested_cs.epv_pts + 0.15 && contested_cs.c_geom > open_cs.c_geom,
            "tight contest must raise c_geom ({:.2} vs {:.2}) and drop EPV ({:.3} vs {:.3})",
            contested_cs.c_geom,
            open_cs.c_geom,
            contested_cs.epv_pts,
            open_cs.epv_pts
        );

        // Fast-closing defender at short range (d0 = 1.0m, closing at 5.5 m/s over 0.60s horizon)
        // must stay on the approach side (>= 0.42m) without inverting alignment or collapsing c_geom.
        engine.state.players[usize::from(a[0])].x_m = shooter_xy[0] + 1.0;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        engine.state.players[usize::from(a[0])].vx_m_s = -5.5;
        engine.state.players[usize::from(a[0])].vy_m_s = 0.0;
        engine.state.players[usize::from(a[0])].facing_rad = core::f64::consts::PI;
        engine.state.sim_tick = 3;
        engine.update_all_player_beliefs();
        let snap = &engine.teams[0].players[shooter_rank];
        let fast_closeout = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            shooter_xy,
            [0.0, 0.0],
            0.0,
            1.0,
            true,
            false,
            0.60,
            0.0,
            0.0,
            0.25,
            false,
        );
        assert!(
            fast_closeout.c_geom >= contested_cs.c_geom * 0.85,
            "fast short-range closeout must not invert alignment: fast_c={:.3} vs static_c={:.3}",
            fast_closeout.c_geom,
            contested_cs.c_geom
        );

        // Paint floater (is_post_up=false, CloseTouch>=78) vs PostUp (is_post_up=true) parity:
        // high CloseTouch + low MidRange must yield higher EPV on driving floater than post-up jumper.
        let rim = engine.geom.rim_xy(1.0);
        let paint_xy = [rim.0 - 3.2, 0.8];
        engine.teams[0].players[shooter_rank].attributes[AttrIdx::CloseTouch] = 92;
        engine.teams[0].players[shooter_rank].attributes[AttrIdx::MidRange] = 60;
        let snap = &engine.teams[0].players[shooter_rank];
        let floater_eval = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            paint_xy,
            [2.0, 0.0],
            0.0,
            1.0,
            false,
            false,
            0.34,
            0.0,
            0.0,
            0.0,
            false,
        );
        let post_eval = eval_belief_shot_epv(
            &engine.geom,
            &engine.tunables,
            &engine.badges,
            engine.shot_kinematics.as_ref(),
            &engine.player_harnesses[0].belief,
            &engine.state.team_states[1].active_lineup_slots,
            &engine.teams[1].players,
            1,
            snap,
            paint_xy,
            [2.0, 0.0],
            0.0,
            1.0,
            false,
            true,
            0.34,
            0.0,
            0.0,
            0.0,
            false,
        );
        assert!(
            floater_eval.epv_pts > post_eval.epv_pts + 0.05,
            "is_post_up=false must classify high-CloseTouch paint shot as Floater ({:.3}) > PostUp Jumper ({:.3})",
            floater_eval.epv_pts,
            post_eval.epv_pts
        );
    }

    #[test]
    fn off_ball_offensive_intents_subscribe_to_pass_in_flight() {
        let mut engine = make_live_engine(802);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let off_coords = [
            (5.5, 0.0),
            (7.0, 5.5),
            (7.0, -5.5),
            (11.5, -5.5),
            (9.5, 1.5),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.action_state = PlayerActionState::Idle;
        }
        for i in 0..5 {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = off_coords[i].0 + 1.4;
            p.y_m = off_coords[i].1;
        }
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.5, 0.0, 1.0];
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();

        for slot in 1..5 {
            let set = engine.extract_affordances(slot, 0, 1);
            assert!(set.len > 0, "off-ball slot {slot} must have affordances");
            for aff in set.as_slice() {
                assert!(
                    (aff.abort_mask & abort_flags::PASS_IN_FLIGHT) != 0,
                    "off-ball affordance {:?} on slot {} must subscribe to PASS_IN_FLIGHT (mask={:#x})",
                    aff.kind,
                    slot,
                    aff.abort_mask
                );
            }
        }
    }

    #[test]
    fn role_binding_is_attribute_based_and_assigns_every_active_slot() {
        let mut engine = make_live_engine(803);
        let h = engine.state.team_states[0].active_lineup_slots;
        let r0 = usize::from(h[0]) % 15;
        engine.teams[0].players[r0].attributes[AttrIdx::ThreePoint] = 98;
        engine.teams[0].players[r0].attributes[AttrIdx::BallHandle] = 94;
        engine.teams[0].players[r0].attributes[AttrIdx::PassAccuracy] = 88;
        engine.teams[0].players[r0].attributes[AttrIdx::TopSpeed] = 96;
        engine.teams[0].players[r0].physical.height_cm = 188.0;
        let r4 = usize::from(h[4]) % 15;
        engine.teams[0].players[r4].attributes[AttrIdx::ThreePoint] = 72;
        engine.teams[0].players[r4].attributes[AttrIdx::BallHandle] = 70;
        engine.teams[0].players[r4].attributes[AttrIdx::PassAccuracy] = 88;
        engine.teams[0].players[r4].attributes[AttrIdx::PassVision] = 90;
        engine.teams[0].players[r4].physical.height_cm = 203.0;

        let roles = engine.assign_lineup_roles(0);
        assert_eq!(roles[4], OffensiveRole::HighPostHub);
        assert_eq!(roles[0], OffensiveRole::PrimaryInitiator);
        for role in roles {
            assert!(matches!(
                role,
                OffensiveRole::PrimaryInitiator
                    | OffensiveRole::SecondaryCreator
                    | OffensiveRole::MovementShooter
                    | OffensiveRole::CornerSpacer
                    | OffensiveRole::RollBig
                    | OffensiveRole::PopStretchBig
                    | OffensiveRole::HighPostHub
            ));
        }
    }
}

mod m9_m10_architecture_tests {
    use super::super::*;
    use crate::config_ir::RuleSet;
    use crate::enums::{CommandSide, DribbleStatus, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;
    use crate::physics::shot::ShotBasket;
    use crate::resolve::ShotForm;
    use crate::{DefensiveRole, IntendedOutcomeClass};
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
        engine
    }

    #[test]
    fn defensive_role_assignment_is_orthogonal_and_home_away_symmetric() {
        let engine = make_live_engine(901);
        let r0 = engine.assign_defensive_roles(0);
        let r1 = engine.assign_defensive_roles(1);
        assert!(r0.contains(&DefensiveRole::RimAnchor));
        assert!(r0.contains(&DefensiveRole::PoaStopper));
        assert!(r0.contains(&DefensiveRole::OffBallChaser));
        assert!(r0.contains(&DefensiveRole::Roamer));
        // Symmetric default rosters must produce symmetric defensive role distributions
        let count_role = |arr: [DefensiveRole; 5], target: DefensiveRole| {
            arr.iter().filter(|&&r| r == target).count()
        };
        assert_eq!(
            count_role(r0, DefensiveRole::RimAnchor),
            count_role(r1, DefensiveRole::RimAnchor)
        );
        assert_eq!(
            count_role(r0, DefensiveRole::PoaStopper),
            count_role(r1, DefensiveRole::PoaStopper)
        );
    }

    #[test]
    fn floater_arc_is_higher_than_jumper_and_rim_out_stays_missed() {
        let basket = ShotBasket {
            rim_xy: (12.73, 0.0),
            rim_z: 3.048,
            attack_dir: 1.0,
        };
        let from = [9.73, 0.0, 2.35];
        let v_floater = basket.launch_field_goal_with_miss_u(
            from,
            IntendedOutcomeClass::Swish,
            ShotForm::Floater,
            0.0,
        );
        let v_jumper = basket.launch_field_goal_with_miss_u(
            from,
            IntendedOutcomeClass::Swish,
            ShotForm::Jumper,
            0.0,
        );
        assert!(
            v_floater[2] > v_jumper[2] + 0.45,
            "Floater vz ({:.3}) must significantly exceed Jumper vz ({:.3})",
            v_floater[2],
            v_jumper[2]
        );
        for miss_u in [0.05, 0.25, 0.50, 0.75, 0.95] {
            let mut pos = from;
            let mut vel = basket.launch_field_goal_with_miss_u(
                from,
                IntendedOutcomeClass::RimOut,
                ShotForm::Floater,
                miss_u,
            );
            let mut terminal = crate::physics::shot::ShotTerminal::InFlight;
            let mut touched_rim = false;
            for _ in 0..35 {
                let adv = basket.advance(&mut pos, &mut vel, touched_rim);
                touched_rim |= adv.rim_touched;
                terminal = adv.terminal;
                if matches!(
                    terminal,
                    crate::physics::shot::ShotTerminal::Made
                        | crate::physics::shot::ShotTerminal::Missed
                ) {
                    break;
                }
            }
            assert_eq!(
                terminal,
                crate::physics::shot::ShotTerminal::Missed,
                "Floater RimOut must stay Missed at miss_u={miss_u}"
            );
        }
    }

    #[test]
    fn dribble_bounce_touches_floor_below_carry_ceiling_with_lateral_hand_offset() {
        let mut engine = make_live_engine(902);
        let r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.ball.owner_slot = Some(0);
        {
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = 2.0;
            p.y_m = 1.0;
            p.z_m = 0.0;
            p.facing_rad = 0.0;
            p.vx_m_s = 3.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Dribble;
            p.footwork.dribble_status = DribbleStatus::Dribbling;
            p.dribble_cycle_ds = 0;
        }
        engine.sync_ball_with_owner();
        let trough = engine.state.ball.position_m;
        assert!(
            trough[2] <= 0.18,
            "Dribble trough z ({:.3}) should approach floor",
            trough[2]
        );
        assert!(
            (trough[1] - 1.0).abs() >= 0.20,
            "Dribble lateral offset ({:.3}) should shift to dribbling hand",
            (trough[1] - 1.0).abs()
        );
        // Peak at half cadence
        engine.state.players[usize::from(r)].dribble_cycle_ds = 2;
        engine.sync_ball_with_owner();
        let peak = engine.state.ball.position_m;
        assert!(
            peak[2] > 0.75 && peak[2] < 1.14,
            "Dribble peak z ({:.3}) must be realistic and below 1.14m carry ceiling",
            peak[2]
        );
    }

    #[test]
    fn bonus_and_speed_mismatch_boost_drive_expected_value() {
        let mut engine = make_live_engine(903);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let h0 = usize::from(h[0]);
        let a0 = usize::from(a[0]);
        engine.state.players[h0].x_m = 6.2;
        engine.state.players[h0].y_m = 0.0;
        engine.state.players[a0].x_m = 7.9;
        engine.state.players[a0].y_m = 0.0;
        engine.state.ball.owner_slot = Some(0);
        engine.state.sim_tick = 2;
        engine.update_all_player_beliefs();

        let rim_xy = engine.geom.rim_xy(1.0);
        let mut base_out = AffordanceSet::default();
        engine.extract_on_ball_affordances(0, h[0], 0, 1, 1.0, rim_xy, &mut base_out);
        let base_drive_ev = base_out
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::Drive)
            .expect("base drive")
            .expected_value;

        // Put away team in bonus + make defender slow big vs quick guard
        engine.state.team_states[1].period_team_fouls = 5;
        engine.teams[0].players[h0 % 15].attributes[AttrIdx::TopSpeed] = 95;
        engine.teams[0].players[h0 % 15].attributes[AttrIdx::LateralAgility] = 94;
        engine.teams[1].players[a0 % 15].attributes[AttrIdx::TopSpeed] = 55;
        engine.teams[1].players[a0 % 15].attributes[AttrIdx::LateralAgility] = 52;
        let mut boost_out = AffordanceSet::default();
        engine.extract_on_ball_affordances(0, h[0], 0, 1, 1.0, rim_xy, &mut boost_out);
        let boost_drive_ev = boost_out
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::Drive)
            .expect("boost drive")
            .expected_value;

        assert!(
            boost_drive_ev > base_drive_ev + 0.08,
            "Bonus + speed mismatch must raise Drive EV: base={:.3} boost={:.3}",
            base_drive_ev,
            boost_drive_ev
        );
    }

    #[test]
    fn m45_frontcourt_backcourt_rule_boundary_is_symmetric_and_blocks_backcourt_pass() {
        for (off_idx, attack_dir) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let def_idx = 1 - off_idx;
            let mut engine = make_live_engine(945 + off_idx as u64);
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            engine.state.backcourt_8s_timer_ds = 0;
            let h_slot = off_idx * 5;
            engine.state.ball.owner_slot = Some(h_slot as u8);
            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
            let off_coords = [
                (attack_dir * 0.25, 0.2),
                (-attack_dir * 2.5, 1.2),
                (attack_dir * 6.5, 4.5),
                (attack_dir * 9.5, -6.8),
                (attack_dir * 7.5, -2.0),
            ];
            for (i, (x, y)) in off_coords.into_iter().enumerate() {
                let p = &mut engine.state.players[usize::from(off_lineup[i])];
                p.x_m = x;
                p.y_m = y;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
                p.facing_rad = if attack_dir > 0.0 {
                    0.0
                } else {
                    core::f64::consts::PI
                };
            }
            for (i, (x, y)) in off_coords.into_iter().enumerate() {
                let p = &mut engine.state.players[usize::from(def_lineup[i])];
                p.x_m = x + attack_dir * 1.4;
                p.y_m = y * 0.7;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
            }
            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();
            let set = engine.extract_affordances(h_slot, off_idx, def_idx);
            let backcourt_mate_slot = (off_idx * 5 + 1) as u8;
            for a in set.as_slice() {
                if a.kind == IntentKind::Pass {
                    assert_ne!(
                        a.target_slot, backcourt_mate_slot,
                        "frontcourt handler (off_idx={off_idx}) must never pass into backcourt"
                    );
                    assert!(
                        a.target_xy[0] * attack_dir > 0.35,
                        "frontcourt pass landing must stay in frontcourt: {:?}",
                        a.target_xy
                    );
                }
                if matches!(a.kind, IntentKind::Hold | IntentKind::Drive) {
                    assert!(
                        a.target_xy[0] * attack_dir >= 0.49,
                        "frontcourt {:?} target must respect midcourt rule boundary: {:?}",
                        a.kind,
                        a.target_xy
                    );
                }
            }
        }
    }

    #[test]
    fn m45_corner_spacing_does_not_penalize_center_axis_teammate() {
        let mut engine = make_live_engine(946);
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.owner_slot = Some(0);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let h_coords = [
            (5.5, 0.20),
            (12.0, 6.85),
            (6.0, -4.2),
            (11.8, -6.85),
            (9.0, -1.8),
        ];
        for (i, (x, y)) in h_coords.into_iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        for (i, (x, y)) in h_coords.into_iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x + 1.1;
            p.y_m = y * 0.85;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        engine.state.sim_tick += 1;
        engine.update_all_player_beliefs();
        let s1 = engine.extract_affordances(1, 0, 1);
        let v_with_center_mate = s1
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::HoldSpace)
            .expect("HoldSpace with y=+0.20")
            .expected_value;
        engine.state.players[usize::from(h[0])].y_m = -0.20;
        engine.state.sim_tick += 1;
        engine.update_all_player_beliefs();
        let s2 = engine.extract_affordances(1, 0, 1);
        let v_with_neg_center_mate = s2
            .as_slice()
            .iter()
            .find(|a| a.kind == IntentKind::HoldSpace)
            .expect("HoldSpace with y=-0.20")
            .expected_value;
        assert!(
            (v_with_center_mate - v_with_neg_center_mate).abs() < 0.05,
            "corner EPV must not suffer false same-half penalty from center-axis teammate (y=+0.20 vs -0.20): {v_with_center_mate:.4} vs {v_with_neg_center_mate:.4}"
        );
    }

    #[test]
    fn open_catch_never_triggers_multi_defender_swarm_and_preserves_matchup_roles_symmetrically() {
        for (off_idx, attack_dir) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let def_idx = 1 - off_idx;
            let mut engine = make_live_engine(970 + off_idx as u64);
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            let h_slot = off_idx * 5; // pos 0 catches wide open in corner!
            engine.state.ball.owner_slot = Some(h_slot as u8);
            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;

            // 5-out offense: pos 0 catches open in strong corner; pos 1..4 spaced at wing/top/weak-wing/weak-corner
            let off_coords = [
                (attack_dir * 11.4, attack_dir * 6.5),  // 0: open corner shooter with ball
                (attack_dir * 7.2, attack_dir * 5.2),   // 1: strong wing
                (attack_dir * 5.4, attack_dir * 0.2),   // 2: top of key
                (attack_dir * 7.5, -attack_dir * 5.4),  // 3: weak wing
                (attack_dir * 11.4, -attack_dir * 6.4), // 4: weak corner
            ];
            // Case A: nominal defender D0 is 2.8m away closing back; D1..D4 guard O1..O4.
            let def_coords_a = [
                (attack_dir * 11.2, attack_dir * 3.7),  // D0: 2.8m from O0 (closing back)
                (attack_dir * 8.1, attack_dir * 4.5),   // D1: guarding O1 (strong wing)
                (attack_dir * 6.6, attack_dir * 0.3),   // D2: guarding O2 (top)
                (attack_dir * 8.5, -attack_dir * 4.4),  // D3: guarding O3 (weak wing)
                (attack_dir * 11.2, -attack_dir * 4.6), // D4: guarding O4 (weak corner)
            ];
            for i in 0..5 {
                let op = &mut engine.state.players[usize::from(off_lineup[i])];
                op.x_m = off_coords[i].0;
                op.y_m = off_coords[i].1;
                op.vx_m_s = 0.0;
                op.vy_m_s = 0.0;
                let dp = &mut engine.state.players[usize::from(def_lineup[i])];
                dp.x_m = def_coords_a[i].0;
                dp.y_m = def_coords_a[i].1;
                dp.vx_m_s = 0.0;
                dp.vy_m_s = 0.0;
            }
            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();

            let mut ball_chasers_a = 0usize;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let set = engine.extract_affordances(d_slot, off_idx, def_idx);
                let best = set
                    .as_slice()
                    .iter()
                    .max_by(|a, b| {
                        (a.expected_value - a.risk_cost)
                            .total_cmp(&(b.expected_value - b.risk_cost))
                    })
                    .expect("defender affordance");
                if best.kind == IntentKind::GuardBall && usize::from(best.target_slot) == h_slot {
                    ball_chasers_a += 1;
                }
            }
            assert_eq!(
                ball_chasers_a, 1,
                "Case A (off_idx={off_idx}): exactly 1 defender must close out on open catch, got {ball_chasers_a}"
            );

            // Case B: nominal defender D0 collapsed deep in paint (4.9m away from corner shooter O0),
            // while strong-wing defender D1 is 3.2m away from O0.
            // Cross-match must hand O0 to D1 and X-Out D0 to O1 -> STILL exactly 1 defender guards O0!
            let d0 = &mut engine.state.players[usize::from(def_lineup[0])];
            d0.x_m = attack_dir * 11.1;
            d0.y_m = attack_dir * 1.6; // 4.9m from O0
            let d1 = &mut engine.state.players[usize::from(def_lineup[1])];
            d1.x_m = attack_dir * 9.0;
            d1.y_m = attack_dir * 4.4; // ~3.19m from O0
            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();

            let mut ball_chasers_b = 0usize;
            let mut d1_guards_o0 = false;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let set = engine.extract_affordances(d_slot, off_idx, def_idx);
                let best = set
                    .as_slice()
                    .iter()
                    .max_by(|a, b| {
                        (a.expected_value - a.risk_cost)
                            .total_cmp(&(b.expected_value - b.risk_cost))
                    })
                    .expect("defender affordance");
                if best.kind == IntentKind::GuardBall && usize::from(best.target_slot) == h_slot {
                    ball_chasers_b += 1;
                    if d_pos == 1 {
                        d1_guards_o0 = true;
                    }
                }
            }
            assert_eq!(
                ball_chasers_b, 1,
                "Case B (off_idx={off_idx}): cross-match X-Out must still produce exactly 1 closeout defender, got {ball_chasers_b}"
            );
            assert!(
                d1_guards_o0,
                "Case B (off_idx={off_idx}): closer wing defender D1 must take the ball via cross-match"
            );
        }
    }

    #[test]
    fn pass_flight_closeout_selects_unique_responder_even_in_former_deadzone_and_triggers_xout() {
        for (off_idx, attack_dir) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let def_idx = 1 - off_idx;
            let mut engine = make_live_engine(972 + off_idx as u64);
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            engine.state.ball.owner_slot = None;
            engine.state.ball.ball_state = crate::enums::BallState::PassFlight;

            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
            // Skip pass flying toward open corner shooter O0 at (11.4, 6.4)
            let off_coords = [
                (attack_dir * 11.4, attack_dir * 6.4),  // 0: receiver (open corner)
                (attack_dir * 7.2, attack_dir * 5.2),   // 1: strong wing
                (attack_dir * 5.4, -attack_dir * 1.0),  // 2: passer
                (attack_dir * 7.5, -attack_dir * 5.4),  // 3: weak wing
                (attack_dir * 11.4, -attack_dir * 6.4), // 4: weak corner
            ];
            // D0 (matchup of O0) is 5.0m away in paint;
            // D1 is 3.60m from O0, D2 is 3.88m from O0 (0.28m gap — inside old (0.20, 0.35] dead-zone!)
            let def_coords = [
                (attack_dir * 11.4, attack_dir * 1.4),  // D0: 5.0m from O0
                (attack_dir * 7.80, attack_dir * 6.4),  // D1: 3.60m from O0
                (attack_dir * 7.52, attack_dir * 6.4),  // D2: 3.88m from O0
                (attack_dir * 8.6, -attack_dir * 4.2),  // D3
                (attack_dir * 11.2, -attack_dir * 4.8), // D4
            ];
            for i in 0..5 {
                let op = &mut engine.state.players[usize::from(off_lineup[i])];
                op.x_m = off_coords[i].0;
                op.y_m = off_coords[i].1;
                op.vx_m_s = 0.0;
                op.vy_m_s = 0.0;
                let dp = &mut engine.state.players[usize::from(def_lineup[i])];
                dp.x_m = def_coords[i].0;
                dp.y_m = def_coords[i].1;
                dp.vx_m_s = 0.0;
                dp.vy_m_s = 0.0;
            }
            // Ball in flight from O2 toward O0
            engine.state.ball.position_m = [attack_dir * 7.4, attack_dir * 1.4, 1.5];
            let dx = off_coords[0].0 - engine.state.ball.position_m[0];
            let dy = off_coords[0].1 - engine.state.ball.position_m[1];
            let len = libm::hypot(dx, dy);
            engine.state.ball.velocity_m_s = [(dx / len) * 14.0, (dy / len) * 14.0, 0.5];

            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();

            let recv_slot = (off_idx * 5) as u8;
            let mut closeout_on_recv = 0usize;
            let mut d0_xout_to_vacated = false;
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let set = engine.extract_affordances(d_slot, off_idx, def_idx);
                for a in set.as_slice() {
                    if a.kind == IntentKind::RotateCloseout {
                        if a.target_slot == recv_slot {
                            closeout_on_recv += 1;
                        } else if d_pos == 0 && usize::from(a.target_slot) == off_idx * 5 + 1 {
                            d0_xout_to_vacated = true;
                        }
                    }
                }
            }
            assert_eq!(
                closeout_on_recv, 1,
                "pass flight (off_idx={off_idx}): exactly 1 defender must emit RotateCloseout on receiver, got {closeout_on_recv}"
            );
            assert!(
                d0_xout_to_vacated,
                "pass flight (off_idx={off_idx}): displaced matchup defender D0 must X-Out rotate to D1's vacated shooter O1"
            );
        }
    }

    #[test]
    fn live_5v5_halfcourt_possessions_never_swarm_three_defenders_onto_single_catch() {
        let mut engine = make_live_engine(975);
        let mut fc_ticks = 0usize;
        let mut swarm_3plus_ticks = 0usize;
        let mut swarm_2_non_blitz_ticks = 0usize;
        let mut sink = NullSimSink;
        for _ in 0..800 {
            let _ = engine.step(&mut sink);
            if engine.state.game_phase != crate::enums::GamePhase::LiveBall
                || !engine.state.ball_in_frontcourt
            {
                continue;
            }
            let Some(poss) = engine.state.possession_side else {
                continue;
            };
            let off_idx = if poss == CommandSide::Home { 0 } else { 1 };
            let def_idx = 1 - off_idx;
            fc_ticks += 1;
            // Count how many defenders simultaneously target the same offensive slot with GuardBall/RotateCloseout
            let mut target_counts = [0u8; 5];
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let intent = engine.player_harnesses[d_slot].intent;
                if matches!(intent.kind, IntentKind::GuardBall | IntentKind::RotateCloseout) {
                    let t = usize::from(intent.target_slot);
                    if t < 10 && t / 5 == off_idx {
                        target_counts[t % 5] += 1;
                    }
                }
            }
            let max_on_one = target_counts.into_iter().max().unwrap_or(0);
            if max_on_one >= 3 {
                swarm_3plus_ticks += 1;
            } else if max_on_one == 2 {
                swarm_2_non_blitz_ticks += 1;
            }
        }
        assert!(fc_ticks > 150, "expected sufficient frontcourt ticks, got {fc_ticks}");
        let swarm_3_pct = (swarm_3plus_ticks as f64) * 100.0 / (fc_ticks as f64);
        let swarm_2_pct = (swarm_2_non_blitz_ticks as f64) * 100.0 / (fc_ticks as f64);
        assert!(
            swarm_3plus_ticks == 0,
            "3+ defenders swarmed a single offensive player on {swarm_3plus_ticks}/{fc_ticks} ({swarm_3_pct:.1}%) frontcourt ticks (2-def ticks={swarm_2_non_blitz_ticks}, {swarm_2_pct:.1}%)"
        );
        assert!(
            swarm_2_pct < 12.0,
            "2-defender overlap too high: {swarm_2_non_blitz_ticks}/{fc_ticks} ({swarm_2_pct:.1}%)"
        );
    }
    #[test]
    fn pnr_ball_screen_plants_against_drop_and_handler_rubs_shoulder_symmetrically() {
        for off_idx in [0usize, 1usize] {
            let def_idx = 1 - off_idx;
            let attack_dir = if off_idx == 0 { 1.0_f64 } else { -1.0_f64 };
            let mut engine = make_live_engine(981);
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            engine.state.ball.ball_state = crate::enums::BallState::Dribble;
            let h_slot = off_idx * 5;
            let s_slot = off_idx * 5 + 4;
            engine.state.ball.owner_slot = Some(h_slot as u8);
            engine.state.ball.position_m = [attack_dir * 5.6, attack_dir * 1.2, 0.9];

            // Handler at top of key, screener planted at hip-side anchor, defender playing 2.2m Drop
            let off_coords = [
                (attack_dir * 5.6, attack_dir * 1.2),
                (attack_dir * 12.2, attack_dir * 6.4),
                (attack_dir * 12.2, -attack_dir * 6.4),
                (attack_dir * 8.2, -attack_dir * 4.8),
                (attack_dir * 6.9, attack_dir * 0.2),
            ];
            let def_coords = [
                (attack_dir * 7.6, attack_dir * 0.8), // Drop ~2.04m off handler
                (attack_dir * 11.4, attack_dir * 5.6),
                (attack_dir * 11.4, -attack_dir * 5.6),
                (attack_dir * 8.8, -attack_dir * 4.0),
                (attack_dir * 9.3, attack_dir * 0.1), // Big dropping in paint
            ];
            for i in 0..5 {
                let or = engine.state.team_states[off_idx].active_lineup_slots[i] as usize;
                let dr = engine.state.team_states[def_idx].active_lineup_slots[i] as usize;
                let op = &mut engine.state.players[or];
                op.x_m = off_coords[i].0;
                op.y_m = off_coords[i].1;
                op.vx_m_s = 0.0;
                op.vy_m_s = 0.0;
                op.facing_rad = if i == 4 {
                    libm::atan2(off_coords[0].1 - off_coords[4].1, off_coords[0].0 - off_coords[4].0)
                } else if attack_dir > 0.0 {
                    0.0
                } else {
                    std::f64::consts::PI
                };
                let dp = &mut engine.state.players[dr];
                dp.x_m = def_coords[i].0;
                dp.y_m = def_coords[i].1;
                dp.vx_m_s = 0.0;
                dp.vy_m_s = 0.0;
                dp.facing_rad = if attack_dir > 0.0 { std::f64::consts::PI } else { 0.0 };
            }
            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();
            // Screener has arrived at anchor and braked to 0 m/s
            engine.player_harnesses[s_slot].intent = crate::engine::l3_cognition::harness::ActiveIntent {
                kind: IntentKind::SetScreen,
                target_slot: h_slot as u8,
                target_xy: [off_coords[4].0, off_coords[4].1],
                commit_ticks: 14,
                elapsed_ticks: 4,
                abort_mask: 0,
                start_tick: engine.state.sim_tick,
                utility: 1.2,
                action_engaged: false,
            };
            engine.translate_all_intents_to_motor(off_idx, def_idx);

            assert_eq!(
                engine.player_harnesses[s_slot].motor.action_override,
                Some(PlayerActionState::SetScreen),
                "off_idx={off_idx}: screener at anchor with Drop defender must legally plant SetScreen"
            );
            let sr = engine.state.team_states[off_idx].active_lineup_slots[4] as usize;
            engine.state.players[sr].action_state = PlayerActionState::SetScreen;

            // Refresh beliefs so handler observes planted SetScreen, then drive rubbing past screener
            engine.state.sim_tick += 1;
            engine.update_all_player_beliefs();
            let h_set = engine.extract_affordances(h_slot, off_idx, def_idx);
            let drive = h_set
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Drive)
                .expect("handler must have Drive affordance off planted screen");
            assert!(
                drive.coach_alignment > 0.0,
                "off_idx={off_idx}: handler Drive must recognize and align with planted screen"
            );
            // Verify roller-tracking + weak-side LowMan Tag when screener slips/rolls
            engine.player_harnesses[s_slot].belief.actors[s_slot].signal_cue =
                crate::engine::l3_cognition::harness::PublicCue::SlipOrRoll as u8;
            let big_def_slot = def_idx * 5 + 4;
            engine.player_harnesses[big_def_slot].belief.actors[s_slot].action_cue =
                PlayerActionState::Sprint as u8;
            engine.player_harnesses[big_def_slot].belief.actors[s_slot].signal_cue =
                crate::engine::l3_cognition::harness::PublicCue::SlipOrRoll as u8;
            let big_set = engine.extract_affordances(big_def_slot, off_idx, def_idx);
            assert!(
                big_set
                    .as_slice()
                    .iter()
                    .any(|a| a.kind == IntentKind::DenyPass && usize::from(a.target_slot) == s_slot),
                "off_idx={off_idx}: screener's defender must track active roller with DenyPass"
            );
        }
    }

    #[test]
    fn live_5v5_halfcourt_produces_planted_pnr_screens_and_rub_drives() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            985,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        let mut recorded_cmds = Vec::new();
        let mut planted_ticks = 0usize;
        let mut rub_drive_ticks = 0usize;
        for _ in 0..1200 {
            let _ = crate::engine::batch_driver::step_with_batch_ai(
                &mut engine,
                &mut sink,
                &mut recorded_cmds,
            );
            if engine.state.game_phase != crate::enums::GamePhase::LiveBall
                || !engine.state.ball_in_frontcourt
            {
                continue;
            }
            let Some(poss) = engine.state.possession_side else {
                continue;
            };
            let off_idx = if poss == CommandSide::Home { 0 } else { 1 };
            let Some(h_slot) = engine.state.ball.owner_slot.map(usize::from) else {
                continue;
            };
            if h_slot / 5 != off_idx {
                continue;
            }
            let h_r = engine.state.team_states[off_idx].active_lineup_slots[h_slot % 5] as usize;
            let hx = engine.state.players[h_r].x_m;
            let hy = engine.state.players[h_r].y_m;
            let h_driving = engine.player_harnesses[h_slot].intent.kind == IntentKind::Drive;
            for p_pos in 0..5 {
                let s_slot = off_idx * 5 + p_pos;
                if s_slot == h_slot {
                    continue;
                }
                let s_r = engine.state.team_states[off_idx].active_lineup_slots[p_pos] as usize;
                if engine.state.players[s_r].action_state == PlayerActionState::SetScreen {
                    planted_ticks += 1;
                    let d = libm::hypot(
                        engine.state.players[s_r].x_m - hx,
                        engine.state.players[s_r].y_m - hy,
                    );
                    if h_driving && d <= 2.1 {
                        rub_drive_ticks += 1;
                    }
                }
            }
        }
        assert!(
            planted_ticks >= 15,
            "expected real planted screens in live 5v5, got {planted_ticks}"
        );
        assert!(
            rub_drive_ticks >= 1,
            "expected handler to actually rub/drive off a planted screen in live 5v5, got {rub_drive_ticks} (planted_ticks={planted_ticks})"
        );
    }

    #[test]
    fn tactical_ball_screen_unifies_screener_selection_and_blocks_non_designated_preemption() {
        use crate::tactical_ir::{
            CompiledActionStep, CompiledActionTrigger, CompiledCoopPrimitive,
            CompiledSituationalProfile, CompiledSpacingAnchor, CompiledSpacingTopology,
            CompiledStepAdvanceCond, CompiledTacticalCatalog, CompiledTeamGameplan, GameSituation,
            ScreenDirection, SidePolicy, TempoProfile, ACTION_STEP_TERMINAL, MAX_ACTION_STEPS,
            MAX_STEP_BRANCHES,
        };
        use hoops_spec::commands::PlayId;

        for (off_idx, sgn) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let def_idx = 1 - off_idx;
            let mut engine = make_live_engine(510 + off_idx as u64);
            let mut steps = [const { None }; MAX_ACTION_STEPS];
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 20 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 4,
                        side: ScreenDirection::TowardMiddle,
                        roll_bias: 0.65,
                        pop_bias: 0.35,
                        angle_bias_rad: 0.0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; MAX_STEP_BRANCHES],
            });
            let action = CompiledActionTrigger {
                action_id: 0,
                name: PlayId::new("high_pnr").unwrap(),
                min_shot_clock_ds: 40,
                step_count: 1,
                steps,
            };
            let profile = CompiledSituationalProfile {
                situation: GameSituation::RegularHalfcourt,
                spacing_id: 0,
                action_weights: vec![(0, 1.0)],
                read_rule_set_id: 0,
                matchup_hunt: None,
                tempo_profile: TempoProfile {
                    early_offense_threshold_ds: 160,
                    crash_offensive_rebounders: 1,
                },
            };
            let make_gp = |team_id: u16| CompiledTeamGameplan {
                team_id,
                role_defs: vec![],
                situational_profiles: vec![profile.clone()],
                defense_gameplan_id: 0,
                defense_situational_overrides: vec![],
                rotation_script: Default::default(),
            };
            let spacing = CompiledSpacingTopology {
                topology_id: 0,
                anchors: [CompiledSpacingAnchor {
                    dist_rim_m: 7.2,
                    angle_rad: 0.0,
                    side_policy: SidePolicy::Center,
                    float_radius_m: 0.7,
                    role_id: 0,
                }; 5],
                drift_gain: 0.65,
                lift_gain: 0.45,
                fill_behind_gain: 0.55,
            };
            engine.tactical_catalog = Some(CompiledTacticalCatalog {
                spacings: vec![spacing],
                actions: vec![action],
                read_rule_sets: vec![],
                team_gameplans: vec![make_gp(0), make_gp(1)],
                role_names: vec![],
            });
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            engine.state.active_play_id[off_idx] = PlayId::new("high_pnr").unwrap();
            engine.state.play_phase_idx[off_idx] = 0;

            let tc = engine
                .tactical_context(off_idx, GameSituation::RegularHalfcourt)
                .unwrap();
            let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
            let scr_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
            let other_pos = (0..5)
                .find(|&p| p != h_pos && p != scr_pos)
                .unwrap();
            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
            let rim_xy = engine.geom.rim_xy(sgn);
            let h_xy = [rim_xy.0 - sgn * 8.0, sgn * 1.2];
            // 故意将非指定队友摆得离持球人更近（2.2m），而战术指定掩护人摆在 4.2m 处
            for p in 0..5 {
                let r = usize::from(off_lineup[p]);
                let (x, y) = if p == h_pos {
                    (h_xy[0], h_xy[1])
                } else if p == scr_pos {
                    (h_xy[0] + sgn * 2.5, h_xy[1] - sgn * 3.2)
                } else if p == other_pos {
                    (h_xy[0] + sgn * 1.6, h_xy[1] + sgn * 1.4)
                } else {
                    (rim_xy.0 - sgn * 2.5, sgn * if p % 2 == 0 { 6.2 } else { -6.2 })
                };
                engine.state.players[r].x_m = x;
                engine.state.players[r].y_m = y;
                engine.state.players[r].vx_m_s = 0.0;
                engine.state.players[r].vy_m_s = 0.0;
                // 让两人都具备合格掩护人属性
                let dr = usize::from(def_lineup[p]);
                // 对位防守人处于沉退（Drop ~3.1m，超过单步覆盖半径但在战术允许倍率内）
                let (dx, dy) = if p == h_pos {
                    (h_xy[0] + sgn * 3.1, h_xy[1])
                } else {
                    (x + sgn * 1.0, y * 0.85)
                };
                engine.state.players[dr].x_m = dx;
                engine.state.players[dr].y_m = dy;
                engine.state.players[dr].vx_m_s = 0.0;
                engine.state.players[dr].vy_m_s = 0.0;
            }
            let h_slot = off_idx * 5 + h_pos;
            let scr_slot = off_idx * 5 + scr_pos;
            let other_slot = off_idx * 5 + other_pos;
            engine.state.ball.ball_state = crate::enums::BallState::Held;
            engine.state.ball.owner_slot = Some(h_slot as u8);
            engine.state.ball.position_m = [h_xy[0], h_xy[1], 1.1];
            engine.state.sim_tick = 40;
            for s in 0..10 {
                engine.player_harnesses[s].belief.last_update_tick = 0;
            }
            engine.update_all_player_beliefs();

            // 1) 持球人在沉退防守下仍能发出 CallScreen，且必须精准点名战术指定的 scr_slot（而非更近的 other_slot）
            let h_set = engine.extract_affordances(h_slot, off_idx, def_idx);
            let call_aff = h_set
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::CallScreen);
            assert!(
                call_aff.is_some(),
                "off_idx={off_idx}: tactical BallScreen handler must be able to CallScreen against Drop defense"
            );
            assert_eq!(
                usize::from(call_aff.unwrap().target_slot),
                scr_slot,
                "off_idx={off_idx}: CallScreen must bind designated tactical screener slot {scr_slot}, not closer teammate {other_slot}"
            );

            // 2) 战术指定掩护人必须生成 SetScreen，不被更近的非指定队友抢占；非指定队友主动让位
            let scr_set = engine.extract_affordances(scr_slot, off_idx, def_idx);
            assert!(
                scr_set
                    .as_slice()
                    .iter()
                    .any(|a| a.kind == IntentKind::SetScreen && usize::from(a.target_slot) == h_slot),
                "off_idx={off_idx}: designated tactical screener must emit SetScreen without preemption"
            );
            let other_set = engine.extract_affordances(other_slot, off_idx, def_idx);
            assert!(
                !other_set
                    .as_slice()
                    .iter()
                    .any(|a| a.kind == IntentKind::SetScreen && usize::from(a.target_slot) == h_slot),
                "off_idx={off_idx}: non-designated teammate must yield ball screen to designated tactical screener"
            );
        }
    }

    #[test]
    fn handler_drive_rays_align_with_tactical_screen_direction_symmetrically() {
        use crate::tactical_ir::{
            CompiledActionStep, CompiledActionTrigger, CompiledCoopPrimitive,
            CompiledSituationalProfile, CompiledSpacingAnchor, CompiledSpacingTopology,
            CompiledStepAdvanceCond, CompiledTacticalCatalog, CompiledTeamGameplan, GameSituation,
            ScreenDirection, SidePolicy, TempoProfile, ACTION_STEP_TERMINAL, MAX_ACTION_STEPS,
            MAX_STEP_BRANCHES,
        };
        use hoops_spec::commands::PlayId;

        let run_case = |off_idx: usize, sgn: f64, side: ScreenDirection| -> f64 {
            let def_idx = 1 - off_idx;
            let mut engine = make_live_engine(520);
            let mut steps = [const { None }; MAX_ACTION_STEPS];
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 20 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 4,
                        side,
                        roll_bias: 0.65,
                        pop_bias: 0.35,
                        angle_bias_rad: 0.0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; MAX_STEP_BRANCHES],
            });
            let action = CompiledActionTrigger {
                action_id: 0,
                name: PlayId::new("high_pnr").unwrap(),
                min_shot_clock_ds: 40,
                step_count: 1,
                steps,
            };
            let profile = CompiledSituationalProfile {
                situation: GameSituation::RegularHalfcourt,
                spacing_id: 0,
                action_weights: vec![(0, 1.0)],
                read_rule_set_id: 0,
                matchup_hunt: None,
                tempo_profile: TempoProfile {
                    early_offense_threshold_ds: 160,
                    crash_offensive_rebounders: 1,
                },
            };
            let make_gp = |team_id: u16| CompiledTeamGameplan {
                team_id,
                role_defs: vec![],
                situational_profiles: vec![profile.clone()],
                defense_gameplan_id: 0,
                defense_situational_overrides: vec![],
                rotation_script: Default::default(),
            };
            let spacing = CompiledSpacingTopology {
                topology_id: 0,
                anchors: [CompiledSpacingAnchor {
                    dist_rim_m: 7.2,
                    angle_rad: 0.0,
                    side_policy: SidePolicy::Center,
                    float_radius_m: 0.7,
                    role_id: 0,
                }; 5],
                drift_gain: 0.65,
                lift_gain: 0.45,
                fill_behind_gain: 0.55,
            };
            engine.tactical_catalog = Some(CompiledTacticalCatalog {
                spacings: vec![spacing],
                actions: vec![action],
                read_rule_sets: vec![],
                team_gameplans: vec![make_gp(0), make_gp(1)],
                role_names: vec![],
            });
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            engine.state.active_play_id[off_idx] = PlayId::new("high_pnr").unwrap();
            engine.state.play_phase_idx[off_idx] = 0;

            let tc = engine
                .tactical_context(off_idx, GameSituation::RegularHalfcourt)
                .unwrap();
            let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
            let scr_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
            let rim_xy = engine.geom.rim_xy(sgn);
            // 翼位持球人与已立定掩护墙（左右对称）
            let h_xy = [rim_xy.0 - sgn * 7.6, sgn * 3.0];
            let s_xy = [h_xy[0] + sgn * 1.1, h_xy[1]];
            for p in 0..5 {
                let r = usize::from(off_lineup[p]);
                let (x, y) = if p == h_pos {
                    (h_xy[0], h_xy[1])
                } else if p == scr_pos {
                    (s_xy[0], s_xy[1])
                } else {
                    (rim_xy.0 - sgn * 2.0, -sgn * (4.0 + p as f64 * 0.6))
                };
                engine.state.players[r].x_m = x;
                engine.state.players[r].y_m = y;
                engine.state.players[r].vx_m_s = 0.0;
                engine.state.players[r].vy_m_s = 0.0;
                if p == scr_pos {
                    engine.state.players[r].action_state = PlayerActionState::SetScreen;
                }
                let dr = usize::from(def_lineup[p]);
                let (dx, dy) = if p == h_pos {
                    (h_xy[0] + sgn * 2.1, h_xy[1])
                } else {
                    (x + sgn * 0.6, y)
                };
                engine.state.players[dr].x_m = dx;
                engine.state.players[dr].y_m = dy;
                engine.state.players[dr].vx_m_s = 0.0;
                engine.state.players[dr].vy_m_s = 0.0;
            }
            let h_slot = off_idx * 5 + h_pos;
            engine.state.ball.ball_state = crate::enums::BallState::Held;
            engine.state.ball.owner_slot = Some(h_slot as u8);
            engine.state.ball.position_m = [h_xy[0], h_xy[1], 1.1];
            engine.state.sim_tick = 40;
            for s in 0..10 {
                engine.player_harnesses[s].belief.last_update_tick = 0;
            }
            engine.update_all_player_beliefs();
            let h_set = engine.extract_affordances(h_slot, off_idx, def_idx);
            let drive = h_set
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Drive)
                .expect("expected Drive affordance off planted screen");
            // 返回沿中路方向的横向分量（>0 表示向中路 y=0 切入，<0 表示向边线/底线切入）
            (drive.target_xy[1] - h_xy[1]) * (-h_xy[1].signum())
        };

        let mid_h = run_case(0, 1.0, ScreenDirection::TowardMiddle);
        let mid_a = run_case(1, -1.0, ScreenDirection::TowardMiddle);
        let base_h = run_case(0, 1.0, ScreenDirection::TowardBaseline);
        let base_a = run_case(1, -1.0, ScreenDirection::TowardBaseline);
        assert!(
            mid_h > 0.0 && mid_a > 0.0,
            "TowardMiddle screen must steer rub drive toward middle symmetrically: mid_h={mid_h:.3}, mid_a={mid_a:.3}"
        );
        assert!(
            mid_h > base_h && mid_a > base_a,
            "TowardMiddle must steer more inward than TowardBaseline symmetrically: mid=({mid_h:.3},{mid_a:.3}) vs base=({base_h:.3},{base_a:.3})"
        );
    }

    #[test]
    fn transition_backcourt_defender_sprints_to_frontcourt_without_tapout_trap_symmetrically() {
        for (off_idx, def_idx, sgn) in [(0usize, 1usize, 1.0_f64), (1usize, 0usize, -1.0_f64)] {
            let mut engine = make_live_engine(141 + off_idx as u64);
            engine.state.possession_side = Some(if off_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            });
            engine.state.ball_in_frontcourt = true;
            let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
            let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
            let rim_xy = engine.geom.rim_xy(sgn);
            // 5 名进攻球员全部落入前场，4 名防守人已回防，唯独 pos=2 防守人滞留在进攻方后场
            for p in 0..5 {
                let r = usize::from(off_lineup[p]);
                engine.state.players[r].x_m = rim_xy.0 - sgn * (4.5 + p as f64 * 0.9);
                engine.state.players[r].y_m = sgn * ((p as f64 - 2.0) * 2.2);
                engine.state.players[r].vx_m_s = 0.0;
                engine.state.players[r].vy_m_s = 0.0;

                let dr = usize::from(def_lineup[p]);
                if p == 2 {
                    engine.state.players[dr].x_m = -sgn * 7.6;
                    engine.state.players[dr].y_m = -sgn * 3.1;
                } else {
                    engine.state.players[dr].x_m = rim_xy.0 - sgn * (3.2 + p as f64 * 0.8);
                    engine.state.players[dr].y_m = sgn * ((p as f64 - 2.0) * 1.9);
                }
                engine.state.players[dr].vx_m_s = 0.0;
                engine.state.players[dr].vy_m_s = 0.0;
                engine.state.players[dr].facing_rad = if sgn > 0.0 {
                    0.0
                } else {
                    std::f64::consts::PI
                };
                engine.state.players[dr].paint_timer_ds = 0;
            }
            engine.state.ball.owner_slot = Some((off_idx * 5) as u8);
            engine.state.ball.ball_state = crate::enums::BallState::Held;
            *engine.state.defense_plans[def_idx].matchups_mut() = [0, 1, 2, 3, 4];
            engine.update_all_player_beliefs();

            let def_slot = def_idx * 5 + 2;
            let out = engine.extract_affordances(def_slot, off_idx, def_idx);
            let best = out
                .as_slice()
                .iter()
                .max_by(|a, b| (a.expected_value + a.spacing_value + a.coach_alignment - a.risk_cost).total_cmp(&(b.expected_value + b.spacing_value + b.coach_alignment - b.risk_cost)))
                .expect("trailing backcourt defender must generate an affordance");
            let progress_toward_frontcourt = (best.target_xy[0] - (-sgn * 7.6)) * sgn;
            assert!(
                progress_toward_frontcourt > 0.5,
                "backcourt defender must sprint toward frontcourt, not freeze at tap_out trap (def_idx={def_idx}, tgt={:?}, progress={progress_toward_frontcourt:.3})",
                best.target_xy
            );
        }
    }
}


mod pr1_local_decision_and_spacing_tests {
    use super::super::off_ball::{
        compute_non_screening_repulsion_shift, eval_non_screening_repulsion_potential,
    };
    use super::super::*;
    use crate::config_ir::RuleSet;
    use crate::enums::{CommandSide, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;
    use crate::OffensiveRole;

    fn make_symmetric_live_engine(seed: u64, off_side: CommandSide) -> SimulationEngine {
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
        engine.state.possession_side = Some(off_side);
        engine.state.ball_in_frontcourt = true;
        engine.state.shot_clock_ds = Some(180);
        // Mirror away team roster attributes to match home team for exact 180° symmetry checks
        for i in 0..engine.teams[0].players.len().min(engine.teams[1].players.len()) {
            engine.teams[1].players[i].attributes = engine.teams[0].players[i].attributes;
            engine.teams[1].players[i].physical = engine.teams[0].players[i].physical.clone();
            engine.teams[1].players[i].tendencies = engine.teams[0].players[i].tendencies.clone();
        }
        engine.coach_intents[1] = engine.coach_intents[0].clone();
        engine
    }

    fn setup_mirror_positions(
        engine: &mut SimulationEngine,
        off_idx: usize,
        dir: f64,
        off_xy: [[f64; 2]; 5],
        def_xy: [[f64; 2]; 5],
        handler_pos: usize,
    ) {
        let def_idx = 1 - off_idx;
        let off_lineup = engine.state.team_states[off_idx].active_lineup_slots;
        let def_lineup = engine.state.team_states[def_idx].active_lineup_slots;
        for i in 0..5 {
            let r = usize::from(off_lineup[i]);
            let p = &mut engine.state.players[r];
            p.x_m = off_xy[i][0] * dir;
            p.y_m = off_xy[i][1] * dir;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = if dir > 0.0 { 0.0 } else { std::f64::consts::PI };
            p.action_state = PlayerActionState::Idle;
            p.paint_timer_ds = 0;

            let dr = usize::from(def_lineup[i]);
            let dp = &mut engine.state.players[dr];
            dp.x_m = def_xy[i][0] * dir;
            dp.y_m = def_xy[i][1] * dir;
            dp.vx_m_s = 0.0;
            dp.vy_m_s = 0.0;
            dp.facing_rad = if dir > 0.0 { std::f64::consts::PI } else { 0.0 };
            dp.action_state = PlayerActionState::Idle;
            dp.paint_timer_ds = 0;
        }
        let h_slot = (off_idx * 5 + handler_pos) as u8;
        engine.state.ball.owner_slot = Some(h_slot);
        engine.state.ball.position_m = [
            off_xy[handler_pos][0] * dir,
            off_xy[handler_pos][1] * dir,
            1.1,
        ];
        engine.update_all_player_beliefs();
    }

    #[test]
    fn pr1_off3s_violation_loss_penalizes_hold_not_rim_shoot_and_is_180_symmetric() {
        let mut results = Vec::new();
        for (off_side, off_idx) in [(CommandSide::Home, 0usize), (CommandSide::Away, 1usize)] {
            let mut eng = make_symmetric_live_engine(1001, off_side);
            let dir = crate::rules::attack_direction(eng.state.quarter, off_idx);
            let rim = eng.geom.rim_xy(dir);
            // Place handler 0.9m in front of the rim (deep inside paint), defenders slightly off
            let off_xy = [
                [rim.0 * dir - 0.9, 0.3],
                [5.5, 5.5],
                [5.5, -5.5],
                [11.0, 6.8],
                [11.0, -6.8],
            ];
            let def_xy = [
                [rim.0 * dir - 2.6, -0.4],
                [7.0, 4.5],
                [7.0, -4.5],
                [11.5, 5.5],
                [11.5, -5.5],
            ];
            setup_mirror_positions(&mut eng, off_idx, dir, off_xy, def_xy, 0);
            let h_roster = eng.state.team_states[off_idx].active_lineup_slots[0];
            let h_slot = off_idx * 5;

            // Low paint timer (0) vs urgent paint timer (22 = 2.2s)
            eng.state.players[usize::from(h_roster)].paint_timer_ds = 0;
            let aff_low = eng.extract_affordances(h_slot, off_idx, 1 - off_idx);
            let shoot_low = aff_low
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Shoot)
                .expect("shoot affordance");
            let hold_low = aff_low
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Hold)
                .expect("hold affordance");

            eng.state.players[usize::from(h_roster)].paint_timer_ds = 22;
            let aff_high = eng.extract_affordances(h_slot, off_idx, 1 - off_idx);
            let shoot_high = aff_high
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Shoot)
                .expect("shoot affordance");
            let hold_high = aff_high
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::Hold)
                .expect("hold affordance");

            let shoot_net = shoot_high.expected_value - shoot_high.risk_cost;
            let hold_net = hold_high.expected_value - hold_high.risk_cost;
            assert!(
                shoot_net > hold_net,
                "rim shoot ({shoot_net:.3}) must strictly beat paint hold ({hold_net:.3}) under off-3s risk"
            );
            assert!(
                hold_high.risk_cost > hold_low.risk_cost + 0.15,
                "hold risk_cost must increase with paint_timer_ds: low={:.3}, high={:.3}",
                hold_low.risk_cost,
                hold_high.risk_cost
            );
            assert!(
                (shoot_high.risk_cost - shoot_low.risk_cost).abs() < 1e-5,
                "shoot risk_cost must not incur off-3s hold penalty"
            );
            assert!(
                !eng.geom
                    .is_in_paint(hold_high.target_xy[0], hold_high.target_xy[1], dir, 0.0),
                "hold target_xy must exit the paint when off-3s is urgent"
            );
            results.push((
                shoot_net,
                hold_net,
                hold_high.risk_cost,
                hold_high.target_xy[0] * dir,
                hold_high.target_xy[1] * dir,
            ));
        }
        let (h, a) = (results[0], results[1]);
        assert!((h.0 - a.0).abs() < 1e-3, "180° symmetry shoot_net: {h:?} vs {a:?}");
        assert!((h.1 - a.1).abs() < 1e-3, "180° symmetry hold_net: {h:?} vs {a:?}");
        assert!((h.2 - a.2).abs() < 1e-3, "180° symmetry hold_risk: {h:?} vs {a:?}");
        assert!((h.3 - a.3).abs() < 1e-3, "180° symmetry exit_x: {h:?} vs {a:?}");
        assert!((h.4 - a.4).abs() < 1e-3, "180° symmetry exit_y: {h:?} vs {a:?}");
    }

    #[test]
    fn pr1_call_screen_time_discount_decays_stalled_screener_and_is_180_symmetric() {
        let mut sym_pair = Vec::new();
        for (off_side, off_idx) in [(CommandSide::Home, 0usize), (CommandSide::Away, 1usize)] {
            let mut eng = make_symmetric_live_engine(1002, off_side);
            eng.coach_intents[off_idx].slot_roles[0] = OffensiveRole::PrimaryInitiator;
            eng.coach_intents[off_idx].slot_roles[4] = OffensiveRole::RollBig;
            let dir = crate::rules::attack_direction(eng.state.quarter, off_idx);
            let off_xy = [
                [5.0, 0.0],
                [8.5, 5.5],
                [8.5, -5.5],
                [12.0, 6.8],
                [9.5, 1.8],
            ];
            let def_xy = [
                [6.4, 0.0],
                [9.2, 4.8],
                [9.2, -4.8],
                [11.8, 5.8],
                [10.2, 1.5],
            ];
            setup_mirror_positions(&mut eng, off_idx, dir, off_xy, def_xy, 0);
            let h_slot = off_idx * 5;
            let s_slot = off_idx * 5 + 4;

            // Stalled screener (vel = 0) at elapsed_ticks = 0 vs 16 (1.6s)
            eng.player_harnesses[h_slot].intent.kind = IntentKind::CallScreen;
            eng.player_harnesses[h_slot].intent.elapsed_ticks = 0;
            let cs_0 = eng
                .extract_affordances(h_slot, off_idx, 1 - off_idx)
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::CallScreen)
                .expect("call_screen at t=0")
                .expected_value;

            eng.player_harnesses[h_slot].intent.elapsed_ticks = 16;
            let cs_stalled = eng
                .extract_affordances(h_slot, off_idx, 1 - off_idx)
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::CallScreen)
                .expect("call_screen stalled at t=1.6s")
                .expected_value;

            // Actively closing screener toward handler
            eng.player_harnesses[h_slot].belief.actors[s_slot].signal_cue =
                crate::engine::l3_cognition::harness::PublicCue::BallScreen as u8;
            eng.player_harnesses[h_slot].belief.actors[s_slot].signal_target_slot = h_slot as u8;
            eng.player_harnesses[h_slot].belief.actors[s_slot].vel_xy = [-4.5 * dir, -1.8 * dir];
            let cs_closing = eng
                .extract_affordances(h_slot, off_idx, 1 - off_idx)
                .as_slice()
                .iter()
                .find(|a| a.kind == IntentKind::CallScreen)
                .expect("call_screen closing at t=1.6s")
                .expected_value;

            assert!(
                cs_stalled < cs_0 * 0.45,
                "stalled screener call_screen must decay sharply by 1.6s: t0={cs_0:.3}, stalled={cs_stalled:.3}"
            );
            assert!(
                cs_closing > cs_stalled,
                "actively closing screener ({cs_closing:.3}) must retain more value than stalled ({cs_stalled:.3})"
            );
            sym_pair.push((cs_0, cs_stalled, cs_closing));
        }
        let (h, a) = (sym_pair[0], sym_pair[1]);
        assert!((h.0 - a.0).abs() < 1e-3, "180° symmetry cs_0: {h:?} vs {a:?}");
        assert!((h.1 - a.1).abs() < 1e-3, "180° symmetry cs_stalled: {h:?} vs {a:?}");
        assert!((h.2 - a.2).abs() < 1e-3, "180° symmetry cs_closing: {h:?} vs {a:?}");
    }

    #[test]
    fn pr1_off_ball_non_screening_repulsion_under_180cm_is_smooth_and_180_symmetric() {
        let mut sym = Vec::new();
        for (off_idx, dir) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let mut belief = crate::engine::l3_cognition::harness::WorldBelief::default();
            let s1 = off_idx * 5 + 1;
            let s2 = off_idx * 5 + 2;
            belief.actors[s1].active = true;
            belief.actors[s1].pos_xy = [6.0 * dir, 1.0 * dir];
            belief.actors[s2].active = true;
            belief.actors[s2].pos_xy = [6.0 * dir, 2.1 * dir]; // 1.1m apart (< 1.8m)

            let (pot_close, min_d) =
                eval_non_screening_repulsion_potential(belief.actors[s1].pos_xy, s1, off_idx, &belief, false);
            assert!(pot_close > 0.25 && (min_d - 1.1).abs() < 1e-6);

            // Screening state must be exempt
            let (pot_screen_self, _) =
                eval_non_screening_repulsion_potential(belief.actors[s1].pos_xy, s1, off_idx, &belief, true);
            assert_eq!(pot_screen_self, 0.0);

            belief.actors[s2].action_cue = PlayerActionState::SetScreen as u8;
            let (pot_screen_mate, _) =
                eval_non_screening_repulsion_potential(belief.actors[s1].pos_xy, s1, off_idx, &belief, false);
            assert_eq!(pot_screen_mate, 0.0);
            belief.actors[s2].action_cue = PlayerActionState::Idle as u8;

            // Displacement pushes s1 away from s2 (along -y*dir)
            let shift = compute_non_screening_repulsion_shift(
                belief.actors[s1].pos_xy,
                s1,
                off_idx,
                &belief,
                false,
                dir,
            );
            assert!(shift[1] * dir < -0.1, "must push away from teammate: {shift:?}");

            // Outside 1.8m radius -> zero potential
            belief.actors[s2].pos_xy = [6.0 * dir, 3.0 * dir]; // 2.0m apart
            let (pot_far, _) =
                eval_non_screening_repulsion_potential(belief.actors[s1].pos_xy, s1, off_idx, &belief, false);
            assert_eq!(pot_far, 0.0);

            sym.push((pot_close, shift[0] * dir, shift[1] * dir));
        }
        assert!((sym[0].0 - sym[1].0).abs() < 1e-5);
        assert!((sym[0].1 - sym[1].1).abs() < 1e-5);
        assert!((sym[0].2 - sym[1].2).abs() < 1e-5);
    }
}

#[cfg(test)]
mod pr2_iso_and_epv_symmetry_tests {
    use super::super::off_ball::{compute_iso_clearout_shift, eval_iso_clearout_fan_repulsion};

    #[test]
    fn iso_clearout_fan_repulsion_and_shift_are_180_degree_symmetric() {
        let h_xy = [5.5, 2.2];
        let rim_h = (12.75, 0.0);
        let cand_h = [8.5, 1.5];
        let pot_h = eval_iso_clearout_fan_repulsion(cand_h, h_xy, rim_h, 0.85);
        let pot_a = eval_iso_clearout_fan_repulsion([-cand_h[0], -cand_h[1]], [-h_xy[0], -h_xy[1]], (-rim_h.0, -rim_h.1), 0.85);
        assert!(pot_h > 0.5, "teammate inside ISO fan must be repelled, got {pot_h}");
        assert!((pot_h - pot_a).abs() < 1e-6, "clear-out fan potential must be 180-deg symmetric: {pot_h} vs {pot_a}");

        let shift_h = compute_iso_clearout_shift(cand_h, h_xy, rim_h, 0.85, 1.0);
        let shift_a = compute_iso_clearout_shift([-cand_h[0], -cand_h[1]], [-h_xy[0], -h_xy[1]], (-rim_h.0, -rim_h.1), 0.85, -1.0);
        assert!(shift_h[1] < -0.2, "strong-side teammate should clear toward weak side, got {shift_h:?}");
        assert!((shift_h[0] + shift_a[0]).abs() < 1e-6 && (shift_h[1] + shift_a[1]).abs() < 1e-6,
            "clear-out shift must be strictly 180-deg antisymmetric: {shift_h:?} vs {shift_a:?}");

        // 中路持球（|handler_y| <= 0.6）+ 偏移分支（|signed_perp| > 0.15）
        let h_mid = [5.5, 0.0];
        let cand_off = [8.5, 0.6];
        let shift_mid_h = compute_iso_clearout_shift(cand_off, h_mid, rim_h, 0.85, 1.0);
        let shift_mid_a = compute_iso_clearout_shift([-cand_off[0], -cand_off[1]], [-h_mid[0], -h_mid[1]], (-rim_h.0, -rim_h.1), 0.85, -1.0);
        assert!(shift_mid_h[1].abs() > 0.2, "off-axis teammate must be cleared: {shift_mid_h:?}");
        assert!((shift_mid_h[0] + shift_mid_a[0]).abs() < 1e-6 && (shift_mid_h[1] + shift_mid_a[1]).abs() < 1e-6,
            "off-axis clear-out shift must be 180-deg antisymmetric: {shift_mid_h:?} vs {shift_mid_a:?}");

        // 中路完全共线退化分支（|handler_y| <= 0.6 && |signed_perp| <= 0.15）
        let cand_col = [8.5, 0.0];
        let shift_col_h = compute_iso_clearout_shift(cand_col, h_mid, rim_h, 0.85, 1.0);
        let shift_col_a = compute_iso_clearout_shift([-cand_col[0], -cand_col[1]], [-h_mid[0], -h_mid[1]], (-rim_h.0, -rim_h.1), 0.85, -1.0);
        assert!(shift_col_h[1].abs() > 0.2, "collinear center-axis teammate must be cleared: {shift_col_h:?}");
        assert!((shift_col_h[0] + shift_col_a[0]).abs() < 1e-6 && (shift_col_h[1] + shift_col_a[1]).abs() < 1e-6,
            "collinear clear-out shift must be 180-deg antisymmetric: {shift_col_h:?} vs {shift_col_a:?}");
    }
}
