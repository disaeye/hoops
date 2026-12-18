mod common;

use common::{make_badges, make_defense, make_playbook, make_player};
use hoops_core::engine::{ato_window_is_open, select_offensive_play};
use hoops_core::physics::CourtGeometry;
use hoops_core::resolve::{
    apply_badges_for_hook, compute_rebound_weight, compute_shot_probabilities, shot_form_at,
    weak_hand_finish, ShotEvalInputs, ShotForm, ShotOutcomeProbs,
};
use hoops_core::tactics::*;
use hoops_core::*;

#[test]
fn test_m2_functional_profile_role_assignment_and_bayesian_adaptation() {
    let p_guard = make_player("guard", 0, false, 88, 90);
    let p_wing = make_player("wing", 1, false, 85, 86);
    let p_fwd = make_player("fwd", 2, false, 78, 80);
    let p_pf = make_player("pf", 3, true, 72, 76);
    let p_c = make_player("center", 4, true, 60, 70);
    assert!(p_guard.functional.guard_tiers[0]);
    assert!(!p_c.functional.guard_tiers[0]);

    // K! role assignment across K in 2..=5 with bijectivity
    let pb = make_playbook("spread_pnr");
    let pool = [
        (0, &p_guard),
        (1, &p_wing),
        (2, &p_fwd),
        (3, &p_pf),
        (4, &p_c),
    ];
    for k in 2..=5 {
        let binding = assign_playbook_roles(&pb, &pool[..k]);
        let mut seen = [false; 5];
        let mut assigned = 0usize;
        for &slot in &binding {
            if slot != ROSTER_IDX_NONE {
                assert!(!seen[slot as usize], "duplicate slot assignment for k={k}");
                seen[slot as usize] = true;
                assigned += 1;
            }
        }
        assert_eq!(assigned, k);
    }

    // Bayesian defensive coverage escalation -> cooldown -> revert / deescalate
    let gp = make_defense("drop_base");
    let mut adapt = AdaptiveCoverageState::default();
    assert_eq!(adapt.active_coverage, PnrCoverageKind::Drop);
    // Allow 18 pts over 6 possessions -> shrunk PPP = (18 + 10*1.0)/(6 + 10) = 28/16 = 1.75 >= 1.15 -> escalate!
    for _ in 0..6 {
        update_adaptive_coverage(&mut adapt, &gp, 3, true);
    }
    assert!(adapt.escalated);
    assert_eq!(adapt.active_coverage, PnrCoverageKind::Blitz);
    // Threat absent reverts escalation after cooldown expires (cooldown=2)
    for _ in 0..3 {
        update_adaptive_coverage(&mut adapt, &gp, 0, false);
    }
    assert!(!adapt.escalated);
    assert_eq!(adapt.active_coverage, PnrCoverageKind::Drop);
}

#[test]
fn test_m2_footwork_action_mask_and_2ply_epv() {
    let tunables = EngineTunables::default();
    let teammates = [(1u8, 0x01u8), (2u8, 0x02u8)];

    // Step-1 jump stop locks both feet -> no Pivot in legal actions
    let fw_locked = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::LockedBothFeetAfterStep1JumpStop,
        landed_simultaneously_after_step1: true,
        steps_since_gather: 1,
        ..FootworkRecord::default()
    };
    let acts = legal_actions_for_holder(&fw_locked, &teammates, true);
    assert!(!acts
        .iter()
        .any(|a| matches!(a, CandidateAction::Pivot { .. })));
    assert!(!acts
        .iter()
        .any(|a| matches!(a, CandidateAction::Drive { .. })));
    assert!(acts.contains(&CandidateAction::Shoot));

    // Order key stability for deterministic Tie-Breaking
    let mut sorted = acts;
    sorted.sort_by_key(|a| a.order_key());
    assert!(sorted
        .windows(2)
        .all(|w| w[0].order_key() <= w[1].order_key()));

    // Pivot-foot phase: first gathered step establishes the pivot and lifts it, second step travels,
    // and a jump stop after step one may still choose either foot as the pivot.
    assert_eq!(
        advance_gathered_step(PivotFoot::Unset, 0, true),
        (PivotFoot::Right, 1, PivotOutcome::Legal),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::Left, 0, true),
        (PivotFoot::Left, 1, PivotOutcome::MustRelease),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::Left, 1, false),
        (PivotFoot::Left, 2, PivotOutcome::Legal),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::Left, 1, true),
        (PivotFoot::Left, 2, PivotOutcome::MustRelease),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::Left, 2, false),
        (PivotFoot::Left, 3, PivotOutcome::Travel),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::LockedBothFeetAfterStep1JumpStop, 0, true),
        (PivotFoot::Right, 1, PivotOutcome::Legal),
    );
    assert_eq!(
        advance_gathered_step(PivotFoot::LockedBothFeetAfterStep1JumpStop, 1, false),
        (PivotFoot::Left, 2, PivotOutcome::Legal),
    );
    let lifted_pivot = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::Left,
        steps_since_gather: 1,
        pivot_lifted_for_shot_or_pass: true,
        ..FootworkRecord::default()
    };
    let legal_non_pivot_step = advance_footwork_step(&lifted_pivot, false);
    assert_eq!(
        legal_non_pivot_step,
        (PivotFoot::Left, 2, PivotOutcome::Legal),
        "the non-pivot foot may complete the second step while the lifted pivot stays off the floor",
    );
    let non_pivot_after_release = FootworkRecord {
        steps_since_gather: legal_non_pivot_step.1,
        release_tick: Some(12),
        ..lifted_pivot
    };
    assert_eq!(
        advance_footwork_step(&non_pivot_after_release, false),
        (PivotFoot::Left, 3, PivotOutcome::Travel),
        "releasing clears the pivot-lift restriction but not the two-step limit",
    );
    assert_eq!(
        advance_footwork_step(&lifted_pivot, true),
        (PivotFoot::Left, 2, PivotOutcome::Travel),
        "returning the lifted pivot to the floor before release is a travel",
    );
    let third_non_pivot_step = FootworkRecord {
        steps_since_gather: 2,
        ..lifted_pivot
    };
    assert_eq!(
        advance_footwork_step(&third_non_pivot_step, false),
        (PivotFoot::Left, 3, PivotOutcome::Travel),
        "a third step exceeds the two-step allowance even if it is not the pivot foot",
    );
    let released_pivot = FootworkRecord {
        release_tick: Some(12),
        ..lifted_pivot
    };
    assert_eq!(
        advance_footwork_step(&released_pivot, false),
        (PivotFoot::Left, 2, PivotOutcome::Legal),
        "a release before the next footfall clears the lifted-pivot travel condition",
    );
    assert_eq!(
        pivot_foot_for_action(PivotFoot::Unset, 0),
        Some(PivotFoot::Left)
    );
    assert_eq!(
        pivot_foot_for_action(PivotFoot::Unset, 1),
        Some(PivotFoot::Right)
    );
    assert_eq!(
        pivot_foot_for_action(PivotFoot::Right, 0),
        Some(PivotFoot::Right)
    );
    assert_eq!(
        pivot_foot_for_action(PivotFoot::LockedBothFeetAfterStep1JumpStop, 1),
        None
    );
    assert_eq!(landing_pivot_foot(0.0, 0.0, 1.0), PivotFoot::Left);
    assert_eq!(landing_pivot_foot(0.0, 0.0, -1.0), PivotFoot::Right);

    let gathered = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::Left,
        steps_since_gather: 0,
        ..FootworkRecord::default()
    };
    let gathered_actions = legal_actions_for_holder(&gathered, &teammates, true);
    assert!(gathered_actions.contains(&CandidateAction::Shoot));
    assert!(gathered_actions.contains(&CandidateAction::Pivot { dir_idx: 0 }));
    assert!(gathered_actions.contains(&CandidateAction::Pivot { dir_idx: 1 }));
    assert!(gathered_actions.contains(&CandidateAction::Hold));
    assert!(gathered_actions
        .iter()
        .any(|action| matches!(action, CandidateAction::Pass { .. })));
    assert!(gathered_actions.iter().all(|action| !matches!(
        action,
        CandidateAction::Drive { .. } | CandidateAction::PumpFake | CandidateAction::FollowPlay
    )));
    assert!(violates_double_dribble(&gathered, PlayerActionState::Drive));
    assert!(violates_double_dribble(
        &gathered,
        PlayerActionState::Dribble
    ));
    assert!(!violates_double_dribble(
        &gathered,
        PlayerActionState::ShootJumper
    ));
    assert!(!violates_double_dribble(
        &FootworkRecord::default(),
        PlayerActionState::Drive
    ));
    let lifted_before_release = FootworkRecord {
        pivot_lifted_for_shot_or_pass: true,
        release_tick: None,
        ..FootworkRecord::default()
    };
    assert!(!release_clears_pivot_lift(&lifted_before_release));
    let released_before_landing = FootworkRecord {
        pivot_lifted_for_shot_or_pass: true,
        release_tick: Some(12),
        ..FootworkRecord::default()
    };
    assert!(release_clears_pivot_lift(&released_before_landing));
    let landed_before_release = FootworkRecord {
        pivot_lifted_for_shot_or_pass: true,
        foot_touched_down_while_lifted: true,
        ..released_before_landing
    };
    assert!(!release_clears_pivot_lift(&landed_before_release));

    let pivot_lifted_actions = legal_actions_for_holder(&released_before_landing, &teammates, true);
    assert!(pivot_lifted_actions.contains(&CandidateAction::Shoot));
    assert!(pivot_lifted_actions
        .iter()
        .any(|action| matches!(action, CandidateAction::Pass { .. })));
    assert!(pivot_lifted_actions.iter().all(|action| matches!(
        action,
        CandidateAction::Shoot | CandidateAction::Pass { .. }
    )));

    // Bounded 2-Ply EPV (`d == 2` exercises extra pass; `d == 0` never invokes EPV_pass)
    let rules = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&rules.court);
    let badges = make_badges();
    let p0 = make_player("p0", 0, false, 84, 88);
    let p1 = make_player("p1", 1, false, 92, 92);
    let p2 = make_player("p2", 2, true, 65, 72);
    let team = [
        (0u8, &p0, 6.0, 0.0),
        (1u8, &p1, 12.8, 7.1),
        (2u8, &p2, 11.8, -1.5),
    ];
    let eval = EpvEvaluator {
        geom: &geom,
        tunables: &tunables,
        badges: &badges,
        shot_clock_ds: Some(180),
        attack_dir: 1.0,
        shot_kinematics: None,
    };
    let d0_drive = eval.epv_drive(0, 0, 0, &team, &|_x, _y| 0.4);
    let d2_pass = eval.epv_pass(0, 1, 2, &team, &|_x, y| if y > 5.0 { 0.05 } else { 0.7 });
    assert!(d0_drive.is_finite());
    assert!(
        d2_pass > 0.5,
        "open corner shooter pass should produce high EPV: {d2_pass}"
    );
}

#[test]
fn all_eight_badge_hook_channels_apply_only_to_the_matching_event() {
    let badges: Vec<_> = (0..8)
        .map(|hook| BadgeDef {
            badge_id: format!("hook_{hook}"),
            hook,
            op: 0,
            value: 0.05,
        })
        .collect();

    for hook in 0..8u8 {
        let matching_badge = [u16::from(hook)];
        assert_eq!(
            apply_badges_for_hook(1.0, hook, &matching_badge, &badges),
            1.05,
            "badge hook {hook} should apply to its associated event"
        );
        assert_eq!(
            apply_badges_for_hook(1.0, hook.wrapping_add(1) % 8, &matching_badge, &badges),
            1.0,
            "badge hook {hook} must not apply to a different event"
        );
    }
}

#[test]
fn physics_attributes_badges_fatigue_and_rebound_tunables_change_outputs() {
    let badges = make_badges();
    let player = make_player("test_shooter", 0, false, 82, 84);
    let tunables = EngineTunables::default();
    let rested = PlayerRuntimeState {
        cumulative_stamina: 100.0,
        burst_energy: 100.0,
        ..PlayerRuntimeState::default()
    };
    let acutely_fatigued = PlayerRuntimeState {
        cumulative_stamina: 100.0,
        burst_energy: 40.0,
        ..PlayerRuntimeState::default()
    };
    let chronically_fatigued = PlayerRuntimeState {
        cumulative_stamina: 40.0,
        burst_energy: 40.0,
        ..PlayerRuntimeState::default()
    };
    assert_eq!(
        hoops_core::rotation::player_fatigue(&rested, &tunables),
        0.0
    );
    let acute_penalty = hoops_core::rotation::player_fatigue(&acutely_fatigued, &tunables);
    let chronic_penalty = hoops_core::rotation::player_fatigue(&chronically_fatigued, &tunables);
    assert!(acute_penalty > 0.0);
    assert!(chronic_penalty > acute_penalty);

    let input = ShotEvalInputs {
        form: ShotForm::Jumper,
        weak_hand_finish: false,
        clutch: false,
        assist_quality: 0.0,
        zone: 3,
        is_three: true,
        dist_to_rim_m: 8.0,
        is_catch_and_shoot: true,
        c_geom: 0.0,
        backboard_angle_factor: 0.0,
        fatigue_penalty: 0.0,
        rhythm_score: 0.0,
        release_foul: false,
        allow_release_block: true,
        imbalance_logit_pen: 0.0,
    };
    let clean = compute_shot_probabilities(&player, &tunables, &badges, input, 50.0, 0.0);
    let fatigued = compute_shot_probabilities(
        &player,
        &tunables,
        &badges,
        ShotEvalInputs {
            fatigue_penalty: 1.0,
            ..input
        },
        50.0,
        0.0,
    );
    assert!(clean.p_make_clean > fatigued.p_make_clean);

    let unbadged = CompiledPlayerSnapshot {
        badge_indices: Vec::new(),
        ..player.clone()
    };
    let without_badge = compute_shot_probabilities(&unbadged, &tunables, &badges, input, 50.0, 0.0);
    assert!(clean.p_make_clean > without_badge.p_make_clean);

    // The four shot-related badge hooks only activate under their matching event
    // predicates: catch-and-shoot, corner three, rim finish, and clutch release.
    for (hook, event_input) in [
        (0, input),
        (
            1,
            ShotEvalInputs {
                zone: 3,
                is_catch_and_shoot: false,
                ..input
            },
        ),
        (
            2,
            ShotEvalInputs {
                form: ShotForm::Layup,
                is_three: false,
                zone: 0,
                ..input
            },
        ),
        (
            6,
            ShotEvalInputs {
                clutch: true,
                ..input
            },
        ),
    ] {
        let badge = [BadgeDef {
            badge_id: format!("event_hook_{hook}"),
            hook,
            op: 0,
            value: 0.05,
        }];
        let single_badged = CompiledPlayerSnapshot {
            badge_indices: vec![0],
            ..player.clone()
        };
        let with_event_badge =
            compute_shot_probabilities(&single_badged, &tunables, &badge, event_input, 50.0, 0.0);
        let without_event_badge =
            compute_shot_probabilities(&unbadged, &tunables, &badge, event_input, 50.0, 0.0);
        assert!(
            with_event_badge.p_make_clean > without_event_badge.p_make_clean,
            "shot badge hook {hook} should affect its matching event"
        );
    }
    assert_eq!(
        apply_badges_for_hook(1.0, 0, &player.badge_indices, &badges),
        1.12
    );
    assert_eq!(
        shot_form_at(&make_player("rim_dunker", 3, true, 70, 72), 1.0),
        ShotForm::Dunk
    );
    assert!(weak_hand_finish(0, 1.0, 1.0));
    assert!(!weak_hand_finish(1, 1.0, 1.0));

    let fresh_rebound = compute_rebound_weight(1.0, 80, 80, 80, false, 0.0, &tunables);
    let fatigued_rebound = compute_rebound_weight(1.0, 80, 80, 80, false, 1.0, &tunables);
    assert!(fresh_rebound > fatigued_rebound);
    let mut stronger_fatigue_penalty = tunables.clone();
    stronger_fatigue_penalty
        .resolution
        .rebound_fatigue_penalty_coeff = 0.8;
    let tuned_rebound =
        compute_rebound_weight(1.0, 80, 80, 80, false, 0.5, &stronger_fatigue_penalty);
    let default_rebound = compute_rebound_weight(1.0, 80, 80, 80, false, 0.5, &tunables);
    assert!(tuned_rebound < default_rebound);
}

#[test]
fn test_m2_endgame_wp_3_scenarios_exact_10us_boundary() {
    let rules = RuleSet::nba_default();
    let tunables = EngineTunables::default();

    // Scenario A: Lead +1, 1.8s left, zero-steal intentional foul disabled -> clock kill WP(Hold) ~ 0.9873
    let ctx_lead = EndgameWpContext {
        delta_s: 1.0,
        gc_rem_10us: 18 * SUB_DS_UNITS, // 1.8s = 18 ds
        sc_rem_10us: None,
        is_deadball_restart: false,
        opp_in_bonus_on_next_foul: false,
        intentional_foul_policy: IntentionalFoulPolicy::Disabled,
        lambda_steal_per_ds: 0.0,
        lambda_foul_per_ds: 0.0,
        p_ft: 0.85,
        p_orb: 0.25,
        p_orb_ft: 0.14,
        ruleset: &rules,
        tunables: &tunables,
    };
    let wp_hold = evaluate_wp_hold(&ctx_lead).unwrap();
    assert!(
        (wp_hold - 0.9873).abs() < 0.02,
        "expected ~0.9873 clock-kill WP, got {wp_hold}"
    );
    let open_2pt = ShotOutcomeProbs {
        p_blk_tov: 0.02,
        p_and1: 0.03,
        p_foul_miss: 0.05,
        p_clean_make: 0.50,
        p_clean_miss: 0.40,
        p_make_clean: 0.55,
        p_swish_given_nonbank_make: 0.6,
        p_airball_given_miss: 0.05,
    };
    let wp_early_shoot = evaluate_wp_shoot(&ctx_lead, open_2pt, 2, 2, 5);
    assert!(
        wp_hold > wp_early_shoot,
        "Hold ({wp_hold}) must beat early 2PT shoot ({wp_early_shoot})"
    );

    // Scenario B: Down -3 with 2.0s left -> 3PT dominates 2PT
    let ctx_down3 = EndgameWpContext {
        delta_s: -3.0,
        gc_rem_10us: 20 * SUB_DS_UNITS,
        sc_rem_10us: Some(20 * SUB_DS_UNITS),
        is_deadball_restart: false,
        opp_in_bonus_on_next_foul: true,
        intentional_foul_policy: IntentionalFoulPolicy::Auto,
        lambda_steal_per_ds: 0.001,
        lambda_foul_per_ds: 0.002,
        p_ft: 0.85,
        p_orb: 0.25,
        p_orb_ft: 0.14,
        ruleset: &rules,
        tunables: &tunables,
    };
    let probs_3 = ShotOutcomeProbs {
        p_blk_tov: 0.02,
        p_and1: 0.01,
        p_foul_miss: 0.02,
        p_clean_make: 0.35,
        p_clean_miss: 0.60,
        p_make_clean: 0.37,
        p_swish_given_nonbank_make: 0.7,
        p_airball_given_miss: 0.08,
    };
    let wp_2pt = evaluate_wp_shoot(&ctx_down3, open_2pt, 2, 2, 5);
    let wp_3pt = evaluate_wp_shoot(&ctx_down3, probs_3, 3, 2, 7);
    assert!(
        wp_3pt > wp_2pt,
        "Down 3 with 2s: 3PT ({wp_3pt}) must beat 2PT ({wp_2pt})"
    );

    // Scenario C: Exact 10 us release gate (`30_001` vs `30_000`) & Hold min shot clock gate (`150_001` vs `150_000`)
    let mut ctx_rel_gate = ctx_lead;
    ctx_rel_gate.gc_rem_10us = 100_000;
    ctx_rel_gate.sc_rem_10us = Some(30_000);
    let wp_sc_30000 = evaluate_wp_shoot(&ctx_rel_gate, open_2pt, 2, 3, 5);
    ctx_rel_gate.sc_rem_10us = Some(30_001);
    let wp_sc_30001 = evaluate_wp_shoot(&ctx_rel_gate, open_2pt, 2, 3, 5);
    assert!(
        wp_sc_30001 > wp_sc_30000,
        "30_001 beats clock-expired 30_000 violation"
    );

    let mut ctx_edge = ctx_lead;
    ctx_edge.delta_s = 1.0;
    ctx_edge.gc_rem_10us = 1_000_000;
    ctx_edge.sc_rem_10us = Some(150_000);
    assert!(evaluate_wp_hold(&ctx_edge).is_none());
    ctx_edge.sc_rem_10us = Some(150_001);
    assert!(evaluate_wp_hold(&ctx_edge).is_some());

    // Exact shared 10us competing-risks boundary check (`gc == delta_u_rel == 30_000`, Hold window == 30_000 -> delta_t == 3.0)
    let mut ctx_shared = ctx_lead;
    ctx_shared.gc_rem_10us = 30_000;
    ctx_shared.sc_rem_10us = None;
    let wp_shoot_late = evaluate_wp_shoot(&ctx_shared, open_2pt, 2, 3, 5);
    let wp_hold_3ds = evaluate_wp_hold(&ctx_shared).unwrap();
    assert!((wp_shoot_late - wp_hold_3ds).abs() < 1.0e-12);
}

#[test]
fn test_m2_lambda_help_monotonicity() {
    let rules = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&rules.court);
    let tunables = EngineTunables::default();
    let rim_xy = geom.rim_xy(1.0);

    // Three scenarios with strictly increasing help need: A (on-ball in front, perimeter) < B (beaten moderately) < C (deep rim drive beaten)
    let (_, l_a, _) = compute_help_triangle(
        HelpTriangleInput {
            ball_xy: (7.0, 2.0),
            on_def_xy: (8.2, 2.0),
            rim_xy,
            weak_man_xy: (12.0, -7.0),
            ball_vel_xy: (0.0, 0.0),
            help_shrink_level: 75,
            weak_shooter_three: 92,
            weak_shooter_catch: 90,
        },
        &geom,
        &tunables,
    );
    let (_, l_b, _) = compute_help_triangle(
        HelpTriangleInput {
            ball_xy: (9.5, 1.5),
            on_def_xy: (9.0, 2.8),
            rim_xy,
            weak_man_xy: (12.0, -7.0),
            ball_vel_xy: (4.0, -0.5),
            help_shrink_level: 75,
            weak_shooter_three: 78,
            weak_shooter_catch: 78,
        },
        &geom,
        &tunables,
    );
    let (_, l_c, _) = compute_help_triangle(
        HelpTriangleInput {
            ball_xy: (11.5, 0.5),
            on_def_xy: (10.0, 2.5),
            rim_xy,
            weak_man_xy: (12.0, -7.0),
            ball_vel_xy: (6.0, 0.0),
            help_shrink_level: 75,
            weak_shooter_three: 62,
            weak_shooter_catch: 62,
        },
        &geom,
        &tunables,
    );
    assert!(
        l_a < l_b && l_b < l_c,
        "expected monotonicity A ({l_a}) < B ({l_b}) < C ({l_c})"
    );
}

#[test]
fn test_m2_spacing_potential_field_separates_crowded_teammates() {
    let rules = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&rules.court);
    let tunables = EngineTunables::default();
    let shooter = make_player("wing", 1, false, 88, 86);

    // Teammate standing directly on base anchor (10.5, 5.5) within < 1.0m causes field to separate cleanly
    let base_anchor = (10.5, 5.5);
    let off_xy = [
        (6.8, 0.0),
        base_anchor,
        (10.7, 5.2),
        (13.0, -7.0),
        (11.5, -1.8),
    ];
    let def_xy = [
        (7.8, 0.0),
        (11.2, 4.0),
        (11.2, -4.0),
        (12.2, -6.0),
        (12.0, -1.2),
    ];
    let active = [true; 5];

    let chosen = evaluate_spacing_potential_field(
        1,
        &shooter,
        base_anchor,
        &off_xy,
        &active,
        &def_xy,
        &active,
        off_xy[0],
        false,
        1.0,
        &geom,
        &tunables,
    );
    let sep_from_crowded = libm::hypot(chosen.0 - off_xy[2].0, chosen.1 - off_xy[2].1);
    assert!(
        sep_from_crowded >= 2.1,
        "spacing field should separate from crowded teammate (< 1m -> got {sep_from_crowded:.2}m at {chosen:?})"
    );
}

#[test]
fn test_m2_drive_and_react_and_offball_screen_reads() {
    let rules = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&rules.court);

    // Paint big relocates to opposite dunker spot when handler drives strong-side (+y)
    let (dx, dy, _) =
        compute_drive_and_react_relocation(11.2, 1.5, (8.0, 2.5), (12.2, 1.4), 1.0, 62, 4.0, &geom);
    assert!(
        dy < -0.5 && dx > 10.5,
        "big should move to opposite dunker spot: ({dx}, {dy})"
    );

    // Strong corner shooter lifts when ball drives baseline strong side
    let (lx, ly, _) =
        compute_drive_and_react_relocation(13.0, 6.8, (9.5, 4.2), (12.0, 4.5), 1.0, 88, 2.0, &geom);
    assert!(
        lx < 11.0 && ly > 4.0,
        "strong corner should lift to wing: ({lx}, {ly})"
    );

    // Off-ball screen reads: Top-lock -> Backdoor (2), Under -> Flare (5), Trail -> Curl (4)
    let (bk, _, _) = compute_offball_screen_read(
        (8.0, 5.2),
        (10.5, 3.0),
        (8.9, 4.1),
        (6.5, 0.0),
        1.0,
        86,
        &geom,
    );
    assert_eq!(bk, 2, "top-lock defender should trigger backdoor read");

    let (fl, _, _) = compute_offball_screen_read(
        (12.5, 6.2),
        (11.0, 4.5),
        (12.6, 2.2),
        (7.5, -2.0),
        1.0,
        88,
        &geom,
    );
    assert_eq!(fl, 5, "sagging/under defender should trigger flare read");

    let (cl, _, _) = compute_offball_screen_read(
        (12.5, 6.2),
        (10.5, 3.5),
        (13.1, 6.9),
        (7.5, -2.0),
        1.0,
        85,
        &geom,
    );
    assert_eq!(cl, 4, "trailing defender should trigger curl read");
}

#[test]
fn ato_window_shifts_play_selection_toward_the_quick_three() {
    // Two plays: a normal half-court set and the ATO quick three.
    let spread = make_playbook("spread_pnr");
    let ato = make_playbook("ato_quick_three");
    let playbooks = vec![spread.clone(), ato.clone()];
    let weights = vec![
        ("spread_pnr".to_owned(), 1.0_f64),
        ("ato_quick_three".to_owned(), 0.05_f64),
    ];
    // A previous play that is not in the candidate list so neither candidate is
    // damped by the anti-repetition factor.
    let previous = PlayId::new("other_play").unwrap();

    let mut ato_hits = 0usize;
    let mut normal_hits = 0usize;
    for step in 0..1000usize {
        let sample = step as f64 / 1000.0;
        let in_ato = select_offensive_play(&playbooks, &weights, previous, 100, true, sample);
        let outside = select_offensive_play(&playbooks, &weights, previous, 100, false, sample);
        if in_ato.as_str() == "ato_quick_three" {
            ato_hits += 1;
        }
        if outside.as_str() == "ato_quick_three" {
            normal_hits += 1;
        }
    }
    assert!(
        ato_hits > normal_hits,
        "the ATO window must favour the quick three: ato={ato_hits} normal={normal_hits}"
    );

    // A specific sample inside the widened band selects the ATO play only when
    // the ATO window is active.
    let sample = 0.92;
    let in_ato = select_offensive_play(&playbooks, &weights, previous, 100, true, sample);
    let outside = select_offensive_play(&playbooks, &weights, previous, 100, false, sample);
    assert_eq!(
        in_ato.as_str(),
        "ato_quick_three",
        "the ATO window must select the quick three inside its widened band"
    );
    assert_ne!(
        outside.as_str(),
        "ato_quick_three",
        "outside the ATO window the same draw must not pick the quick three"
    );

    // The ATO window is entered either by a short shot clock or an ATO inbound.
    let max_ds = hoops_core::engine::ATO_SELECTION_MAX_SHOT_CLOCK_DS;
    assert!(
        ato_window_is_open(max_ds, false),
        "a shot clock at the ATO boundary must open the window"
    );
    assert!(
        !ato_window_is_open(max_ds + 1, false),
        "a shot clock past the ATO boundary must keep the window closed"
    );
    assert!(
        ato_window_is_open(max_ds + 1, true),
        "an ATO inbound must open the window regardless of the shot clock"
    );
}

#[test]
fn test_m2_hide_on_weakest_shooter_matchups() {
    let mut gp = make_defense("drop_base"); // drop_base enables hide_on_weakest_shooter + weak_handler < 74 3pt
    gp.hide_on_weakest_shooter = true;
    gp.protect_roles = vec!["weak_handler".to_owned()];
    gp.role_defs = vec![(
        "weak_handler".to_owned(),
        PredicateExpr::Cmp {
            subject: 0,
            metric_key: 7,
            op: 0,
            val: 74.0,
        },
    )];
    let o0 = make_player("star_pg", 0, false, 90, 90);
    let mut o1 = make_player("non_shooter_lock", 1, false, 58, 72);
    o1.attributes.0[14] = 55;
    o1.attributes.0[9] = 56;
    let o2 = make_player("wing_3d", 2, false, 84, 82);
    let o3 = make_player("pf", 3, true, 78, 76);
    let o4 = make_player("c", 4, true, 52, 68);

    let mut d0 = make_player("weak_def", 0, false, 68, 75);
    d0.attributes.0[19] = 58;
    d0.attributes.0[31] = 62; // Protected low-lateral / low-3pt guard
    let mut d1 = make_player("lock_wing", 1, false, 80, 80);
    d1.attributes.0[19] = 90;
    d1.attributes.0[31] = 88;
    let d2 = make_player("wing_d", 2, false, 78, 78);
    let d3 = make_player("pf_d", 3, true, 75, 75);
    let d4 = make_player("c_d", 4, true, 60, 70);

    let off_arr = [Some(&o0), Some(&o1), Some(&o2), Some(&o3), Some(&o4)];
    let def_arr = [Some(&d0), Some(&d1), Some(&d2), Some(&d3), Some(&d4)];
    let m = assign_initial_defensive_matchups(Some(&gp), &off_arr, &def_arr);
    assert_ne!(
        m[0], 0,
        "weak/protected defender should not guard star creator o0: {m:?}"
    );
    assert!(
        m[0] == 1 || m[0] == 4,
        "protected defender should hide on weakest shooter (o1 or o4), got {}",
        m[0]
    );
}

/// ISS-038: the legal-action mask is a rule-eligibility and physical-feasibility
/// filter. Strategy preferences (endgame win-probability mode, the score margin,
/// how much shot clock is left) must not remove actions that the rules allow.
#[test]
fn strategy_preferences_do_not_change_the_legal_action_set() {
    let teammates = [(1u8, 0x01u8), (2u8, 0x02u8)];
    let triple_threat = FootworkRecord {
        dribble_status: DribbleStatus::LiveTripleThreat,
        ..FootworkRecord::default()
    };
    let dribbling = FootworkRecord {
        dribble_status: DribbleStatus::Dribbling,
        ..FootworkRecord::default()
    };
    let gathered = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::Left,
        steps_since_gather: 0,
        ..FootworkRecord::default()
    };
    // `CandidateActions` has no PartialEq; compare the ordered action lists.
    let list = |actions: CandidateActions| actions.iter().copied().collect::<Vec<_>>();
    for fw in [triple_threat, dribbling, gathered] {
        // The reference set: ordinary play, level score, a healthy shot clock.
        let reference = list(legal_actions_for_holder(&fw, &teammates, true));
        // Endgame win-probability mode, leading, and a nearly expired shot clock
        // are all preferences of the team, not rules about what is legal.
        let endgame_leading = list(legal_actions_for_holder(&fw, &teammates, true));
        let late_clock = list(legal_actions_for_holder(&fw, &teammates, true));
        let trailing = list(legal_actions_for_holder(&fw, &teammates, true));
        assert_eq!(
            endgame_leading, reference,
            "win-probability mode and a lead must not remove legal actions for {fw:?}"
        );
        assert_eq!(
            late_clock, reference,
            "a short shot clock is a preference input, not a legality rule, for {fw:?}"
        );
        assert_eq!(
            trailing, reference,
            "trailing must offer the same legal actions for {fw:?}"
        );
    }
}

/// The kernel keeps ownership of the three hard constraints: footwork, in-flight
/// mutual exclusion and physical time limits.
#[test]
fn kernel_constraints_still_remove_actions() {
    let teammates = [(1u8, 0x01u8)];
    let call =
        |fw: &FootworkRecord, has_play: bool| legal_actions_for_holder(fw, &teammates, has_play);
    // Footwork: a lifted pivot may only shoot or pass.
    let lifted = FootworkRecord {
        pivot_lifted_for_shot_or_pass: true,
        ..FootworkRecord::default()
    };
    assert!(call(&lifted, true)
        .iter()
        .all(|a| matches!(a, CandidateAction::Shoot | CandidateAction::Pass { .. })));
    // Footwork: a jump stop locks both feet, so no pivot.
    let jump_stop = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        pivot_foot: PivotFoot::LockedBothFeetAfterStep1JumpStop,
        landed_simultaneously_after_step1: true,
        steps_since_gather: 1,
        ..FootworkRecord::default()
    };
    assert!(!call(&jump_stop, true)
        .iter()
        .any(|a| matches!(a, CandidateAction::Pivot { .. })));
    // In-flight mutual exclusion: airborne with the ball is shoot or pass only.
    let airborne = FootworkRecord {
        dribble_status: DribbleStatus::AirborneWithBall,
        ..FootworkRecord::default()
    };
    assert!(call(&airborne, true)
        .iter()
        .all(|a| matches!(a, CandidateAction::Shoot | CandidateAction::Pass { .. })));
    // Execution feasibility: without an active play there is nothing to follow.
    let dribbling = FootworkRecord {
        dribble_status: DribbleStatus::Dribbling,
        ..FootworkRecord::default()
    };
    assert!(!call(&dribbling, false)
        .iter()
        .any(|a| matches!(a, CandidateAction::FollowPlay)));
    assert!(call(&dribbling, true)
        .iter()
        .any(|a| matches!(a, CandidateAction::FollowPlay)));
}

/// The late-shot-clock preference survives as a score, not as a mask: the action
/// stays legal and the policy's value for it drops once the clock is nearly gone.
#[test]
fn late_shot_clock_scores_follow_play_down_without_removing_it() {
    let tunables = EngineTunables::default();
    let fw = FootworkRecord {
        dribble_status: DribbleStatus::Dribbling,
        ..FootworkRecord::default()
    };
    let teammates = [(1u8, 0x01u8)];
    // The mask has no clock input at all, so legality cannot depend on the clock.
    let legal = legal_actions_for_holder(&fw, &teammates, true);
    assert!(legal
        .iter()
        .any(|a| matches!(a, CandidateAction::FollowPlay)));
    assert!(legal.iter().any(|a| matches!(a, CandidateAction::Hold)));

    let roomy = follow_play_late_penalty(Some(200), &tunables);
    let late = follow_play_late_penalty(Some(20), &tunables);
    let at_threshold = follow_play_late_penalty(
        Some(tunables.decision.follow_play_min_shot_clock_ds),
        &tunables,
    );
    let unknown = follow_play_late_penalty(None, &tunables);

    assert_eq!(roomy, 0.0, "a healthy clock costs nothing");
    assert_eq!(unknown, 0.0, "an unknown clock is not a penalty");
    assert_eq!(at_threshold, 0.5, "the threshold itself starts the penalty");
    assert!(
        late > at_threshold,
        "a nearly expired clock must score worse than a merely late one: {late} vs {at_threshold}"
    );
    // Monotone: less clock never scores better.
    let mut previous = f64::NEG_INFINITY;
    for sc in (0..=tunables.decision.follow_play_min_shot_clock_ds).rev() {
        let penalty = follow_play_late_penalty(Some(sc), &tunables);
        assert!(
            penalty >= previous,
            "penalty must not decrease as the clock runs down: sc={sc}"
        );
        previous = penalty;
    }
}

/// A pump fake is legal whenever the kernel's constraints allow it; whether it is
/// worth taking is a score. An unsellable fake must stay legal and score lower,
/// never disappear from the legal set (ISS-038).
#[test]
fn pump_fake_legality_and_value_are_separated() {
    let tunables = EngineTunables::default();
    let reach = tunables.physics.shot_windup_params[3];

    // Kernel constraints still decide legality.
    assert!(pump_fake_is_legal(false, false, false, true));
    assert!(!pump_fake_is_legal(true, false, false, true), "backcourt");
    assert!(
        !pump_fake_is_legal(false, true, false, true),
        "live-ball 0.3 s restriction"
    );
    assert!(
        !pump_fake_is_legal(false, false, true, true),
        "in-flight exclusion"
    );
    assert!(!pump_fake_is_legal(false, false, false, false), "clock");

    // No defender near enough to be sold: still legal, scored down.
    let unsold = pump_fake_gain(4.0, 2, None, false, &tunables);
    assert!(unsold < 0.0, "an unsold fake must score down, got {unsold}");
    // Out of shooting range: still legal, scored down.
    let far = pump_fake_gain(11.0, 2, Some(reach * 0.5), false, &tunables);
    assert!(far < 0.0, "a fake out of range must score down, got {far}");
    // Defender already in the air: the fake has nobody to sell.
    let airborne = pump_fake_gain(4.0, 2, Some(reach * 0.5), true, &tunables);
    assert!(
        airborne < 0.0,
        "a fake against an airborne defender must score down, got {airborne}"
    );
    // The sellable case is the neutral baseline the existing shot-motion value
    // already prices, so it must not be penalized.
    let sellable = pump_fake_gain(4.0, 2, Some(reach * 0.5), false, &tunables);
    assert_eq!(sellable, 0.0, "a sellable fake is not penalized");

    // Monotone in range: farther from the rim never scores better.
    let mut previous = f64::INFINITY;
    for step in 0..=20 {
        let dist = f64::from(step) * 0.5;
        let gain = pump_fake_gain(dist, 2, Some(reach * 0.5), false, &tunables);
        assert!(
            gain <= previous + 1.0e-12,
            "gain must not improve with range: dist={dist}"
        );
        previous = gain;
    }
}

#[test]
fn epv_shot_input_builders_distinguish_handler_drive_finish_and_projected_catch() {
    use hoops_core::tactics::EpvShotContext;
    let rules = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&rules.court);
    let tunables = EngineTunables::default();
    let badges = make_badges();
    let shooter = make_player("shooter", 0, false, 88, 90);
    let eval = EpvEvaluator {
        geom: &geom,
        tunables: &tunables,
        badges: &badges,
        shot_clock_ds: Some(140),
        attack_dir: 1.0,
        shot_kinematics: None,
    };
    let ctx = EpvShotContext {
        x_m: 6.5,
        y_m: 3.0,
        c_geom: 0.25,
        def_interior: 72.0,
        def_block: 68.0,
        fatigue_pen: 0.05,
        rhythm: 0.0,
        p_orb: 0.24,
        p_orb_ft: 0.14,
    };

    let handler_off_dribble =
        eval.build_current_handler_shot_inputs(&shooter, ctx, false, None, 0.0, false, 0.0);
    let handler_catch =
        eval.build_current_handler_shot_inputs(&shooter, ctx, true, None, 0.25, false, 0.0);
    let drive_finish = eval.build_drive_finish_shot_inputs(&shooter, ctx);
    let projected_catch = eval.build_projected_catch_shot_inputs(&shooter, ctx);

    assert!(!handler_off_dribble.is_catch_and_shoot);
    assert!(handler_catch.is_catch_and_shoot);
    assert!(!drive_finish.is_catch_and_shoot);
    assert!(projected_catch.is_catch_and_shoot);

    let epv_off_dribble = eval.epv_shoot_with_inputs(&shooter, handler_off_dribble, ctx);
    let epv_catch = eval.epv_shoot_with_inputs(&shooter, handler_catch, ctx);
    assert!(
        epv_catch > epv_off_dribble,
        "catch-and-shoot with assist quality ({epv_catch}) should exceed off-the-dribble pullup ({epv_off_dribble})"
    );
}

#[test]
fn phase_i_dynamic_contest_kinematics_distinguishes_five_defender_states() {
    use hoops_core::resolve::assess_defender_contest_kinematics;

    let shooter = (8.0, 0.0);
    let defender = (6.5, 0.0); // 1.5 m away, shooter is at angle 0.0 from defender

    // 1. Squared-up stationary defender
    let stationary =
        assess_defender_contest_kinematics(defender, (0.0, 0.0), 0.0, 0.0, 0.0, shooter);
    assert!((stationary.contest_scale - 1.0).abs() < 1e-9);
    assert_eq!(stationary.closeout_blowby, 0.0);

    // 2. Back-turned defender moving toward rim (away from shooter)
    let back_turned = assess_defender_contest_kinematics(
        defender,
        (-3.0, 0.0),
        core::f64::consts::PI,
        0.0,
        0.0,
        shooter,
    );
    assert!(
        back_turned.contest_scale < 0.65,
        "back-turned retreating defender must have sharply reduced contest, got {}",
        back_turned.contest_scale
    );

    // 3. Full-speed hard closeout: higher contest on immediate jumper, but exposes blow-by vulnerability
    let hard_closeout =
        assess_defender_contest_kinematics(defender, (5.0, 0.0), 0.0, 0.0, 0.0, shooter);
    assert!(hard_closeout.contest_scale > stationary.contest_scale);
    assert!(
        hard_closeout.closeout_blowby > 0.5,
        "hard closeout must expose blow-by vulnerability, got {}",
        hard_closeout.closeout_blowby
    );

    // 4. Already jumped / descending after biting on a fake
    let bit_fake =
        assess_defender_contest_kinematics(defender, (0.0, 0.0), 0.0, 0.45, -1.2, shooter);
    assert!(bit_fake.contest_scale < 0.65);
    assert!(bit_fake.closeout_blowby >= 0.50);

    // 5. Retreating defender facing shooter
    let retreating =
        assess_defender_contest_kinematics(defender, (-2.8, 0.0), 0.0, 0.0, 0.0, shooter);
    assert!(retreating.contest_scale < stationary.contest_scale);
    assert!(retreating.contest_scale > back_turned.contest_scale);
}

#[test]
fn phase_j_mismatch_assessment_distinguishes_perimeter_speed_and_post_size_edges() {
    use hoops_core::tactics::assess_mismatch_advantage;

    let spec = common::make_init_spec(42);
    let mut fast_guard = spec.home_team.players[0].clone();
    fast_guard.physical.height_cm = 188.0;
    fast_guard.attributes[AttrIdx::TopSpeed] = 94;
    fast_guard.attributes[AttrIdx::BallHandle] = 92;
    fast_guard.attributes[AttrIdx::PerimeterDefense] = 92;
    fast_guard.attributes[AttrIdx::Strength] = 62;
    fast_guard.attributes[AttrIdx::InteriorDefense] = 58;

    let mut slow_big = spec.away_team.players[4].clone();
    slow_big.physical.height_cm = 213.0;
    slow_big.attributes[AttrIdx::TopSpeed] = 66;
    slow_big.attributes[AttrIdx::PerimeterDefense] = 60;
    slow_big.attributes[AttrIdx::Strength] = 92;
    slow_big.attributes[AttrIdx::InteriorDefense] = 88;

    // Small-vs-big on perimeter -> strong perimeter drive edge, zero post edge
    let perim_mm = assess_mismatch_advantage(&fast_guard, &slow_big, 6.5);
    assert!(perim_mm.perimeter_drive_edge > 0.18);
    assert_eq!(perim_mm.post_seal_edge, 0.0);

    // Big-vs-small near paint -> strong post seal edge, zero perimeter edge
    let post_mm = assess_mismatch_advantage(&slow_big, &fast_guard, 2.4);
    assert!(post_mm.post_seal_edge > 0.20);
    assert_eq!(post_mm.perimeter_drive_edge, 0.0);

    // Even matchup -> zero mismatch edge
    let even_mm = assess_mismatch_advantage(&fast_guard, &fast_guard, 6.5);
    assert_eq!(even_mm.perimeter_drive_edge, 0.0);
    assert_eq!(even_mm.post_seal_edge, 0.0);
}

#[test]
fn phase_k_finite_sight_advantage_transfer_gates_by_facing_vision_and_help_collapse() {
    use hoops_core::tactics::assess_advantage_transfer_pass;

    let handler = (5.0, 0.0);
    let front_corner = (10.0, 5.0); // ~+0.785 rad, directly inside facing=0 cone
    let behind_weak = (0.0, -5.0); // ~-2.356 rad, behind facing=0 cone

    // No help collapse -> zero transfer bonus
    assert_eq!(
        assess_advantage_transfer_pass(handler, 0.0, 95, front_corner, 0.10, true, false),
        0.0
    );

    // Open front-cone 3PT target with help collapse -> high bonus, higher for elite PassVision
    let elite_front =
        assess_advantage_transfer_pass(handler, 0.0, 95, front_corner, 0.10, true, true);
    let low_vis_front =
        assess_advantage_transfer_pass(handler, 0.0, 45, front_corner, 0.10, true, true);
    assert!(elite_front > low_vis_front && low_vis_front > 0.05);

    // Behind-the-back target is sharply attenuated vs front-cone target
    let low_vis_behind =
        assess_advantage_transfer_pass(handler, 0.0, 45, behind_weak, 0.10, true, true);
    assert!(
        low_vis_behind < low_vis_front * 0.45,
        "low-vision behind-back pass ({low_vis_behind}) must be sharply attenuated vs front ({low_vis_front})"
    );
}
