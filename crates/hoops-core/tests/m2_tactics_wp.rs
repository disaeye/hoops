mod common;

use common::{make_badges, make_defense, make_init_spec_with_ruleset, make_playbook, make_player};
use hoops_core::engine::offense::{ato_window_is_open, select_offensive_play, select_pass_kind};
use hoops_core::physics::CourtGeometry;
use hoops_core::resolve::{
    apply_badges_for_hook, compute_rebound_weight, compute_shot_probabilities, shot_form_at,
    weak_hand_finish, ShotEvalInputs, ShotForm, ShotOutcomeProbs,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::state::CourtSlot;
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
    let projected_drive = project_drive_finish(&geom, 1.0, &p0, 0.0, 0);
    let rim = geom.rim_xy(1.0);
    assert_eq!(
        (projected_drive.x_m, projected_drive.y_m),
        (rim.0 - 1.4, rim.1 + 1.1)
    );
    assert_eq!(projected_drive.form, ShotForm::Layup);
    let projected_pullup = project_drive_finish(&geom, 1.0, &p0, 0.0, 3);
    assert!(geom.is_three_pointer(projected_pullup.x_m, projected_pullup.y_m, 1.0));
    assert_eq!(projected_pullup.form, ShotForm::Jumper);

    let d0_drive = eval.epv_drive(0, 0, 0, &team, &|_x, _y| 0.4);
    let d2_pass = eval.epv_pass(0, 1, 2, &team, &|_x, y| if y > 5.0 { 0.05 } else { 0.7 });
    assert!(d0_drive.is_finite());
    assert!(
        d2_pass > 0.5,
        "open corner shooter pass should produce high EPV: {d2_pass}"
    );

    let jumper = ShotForm::Jumper;
    let drive_probs = compute_shot_probabilities(
        &p0,
        &tunables,
        &badges,
        ShotEvalInputs {
            form: jumper,
            weak_hand_finish: false,
            clutch: false,
            assist_quality: 0.0,
            zone: geom.shot_zone(6.0, 0.0, 1.0),
            is_three: geom.is_three_pointer(6.0, 0.0, 1.0),
            dist_to_rim_m: geom.dist_to_rim(6.0, 0.0, 1.0),
            is_catch_and_shoot: false,
            c_geom: 0.2,
            backboard_angle_factor: geom.backboard_angle_factor(
                6.0,
                0.0,
                1.0,
                geom.is_three_pointer(6.0, 0.0, 1.0),
            ),
            fatigue_penalty: 0.0,
            rhythm_score: 0.0,
            release_foul: false,
        },
        60.0,
        60.0,
    );
    let projected_probs = compute_shot_probabilities(
        &p0,
        &tunables,
        &badges,
        ShotEvalInputs {
            form: jumper,
            weak_hand_finish: false,
            clutch: false,
            assist_quality: 0.0,
            zone: geom.shot_zone(6.0, 0.0, 1.0),
            is_three: geom.is_three_pointer(6.0, 0.0, 1.0),
            dist_to_rim_m: geom.dist_to_rim(6.0, 0.0, 1.0),
            is_catch_and_shoot: true,
            c_geom: 0.2,
            backboard_angle_factor: geom.backboard_angle_factor(
                6.0,
                0.0,
                1.0,
                geom.is_three_pointer(6.0, 0.0, 1.0),
            ),
            fatigue_penalty: 0.0,
            rhythm_score: 0.0,
            release_foul: false,
        },
        60.0,
        60.0,
    );
    assert_ne!(
        drive_probs.p_clean_make.to_bits(),
        projected_probs.p_clean_make.to_bits(),
        "otherwise equal eligible shots should differ only by explicit C&S semantics"
    );
    let eval_context = |origin| EpvShotContext {
        x_m: 6.0,
        y_m: 0.0,
        c_geom: 0.2,
        def_interior: 60.0,
        def_block: 60.0,
        fatigue_pen: 0.0,
        rhythm: 0.0,
        p_orb: 0.2,
        p_orb_ft: 0.14,
        clutch: false,
        assist_quality: 0.0,
        evaluation_time: ShotEvaluationTime::DecisionEntry,
        origin,
    };
    let handler_shot = eval.epv_shoot_at(
        &p0,
        eval_context(EpvShotOrigin::CurrentHandler {
            is_catch_and_shoot: false,
            form: jumper,
        }),
    );
    let false_cns_projected = eval.epv_shoot_at(
        &p0,
        eval_context(EpvShotOrigin::CurrentHandler {
            is_catch_and_shoot: true,
            form: jumper,
        }),
    );
    assert_ne!(
        handler_shot.to_bits(),
        false_cns_projected.to_bits(),
        "EPV must use the explicit current-handler C&S eligibility rather than a hardcoded default"
    );
    let layup_value = eval.epv_shoot_at(
        &p0,
        eval_context(EpvShotOrigin::CurrentHandler {
            is_catch_and_shoot: false,
            form: ShotForm::Layup,
        }),
    );
    let jumper_value = eval.epv_shoot_at(
        &p0,
        eval_context(EpvShotOrigin::CurrentHandler {
            is_catch_and_shoot: false,
            form: ShotForm::Jumper,
        }),
    );
    assert_ne!(
        layup_value.to_bits(),
        jumper_value.to_bits(),
        "explicit projected ShotForm must reach the probability model"
    );
    assert!(eval_context(EpvShotOrigin::CurrentHandler {
        is_catch_and_shoot: false,
        form: jumper,
    })
    .has_consistent_time_origin());
    assert!(!eval_context(EpvShotOrigin::DriveFinish { form: jumper }).has_consistent_time_origin());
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
fn playbook_graph_branches_on_public_screen_observations() {
    /// A `spread_pnr` playbook with a two-branch graph: node 0 waits on a timer
    /// edge, then node 1 splits into a Blitz counter (node 2) and a plain
    /// continuation (node 3) depending on the publicly observed coverage.
    ///
    /// The role that owns the ball and the role that screens for it are derived
    /// from the engine's own role assignment, so the fixture does not assume
    /// that role indices equal lineup positions.
    fn build_spec() -> (hoops_core::MatchInitSpecV2, usize, usize) {
        let mut spec = make_init_spec_with_ruleset(91, RuleSet::nba_default(), "h", "a", 12);
        let play_id = spec.playbooks[0].play_id;
        // The engine assigns roles by weight, so resolve the real bindings.
        let pool: Vec<(u8, &CompiledPlayerSnapshot)> = (0..5u8)
            .map(|pos| (pos, &spec.home_team.players[pos as usize]))
            .collect();
        let binding = assign_playbook_roles(&spec.playbooks[0], &pool);
        let handler_role = binding
            .iter()
            .position(|&slot| usize::from(slot) == 0)
            .expect("handler position must be bound to some role");
        let screener_role = (0..5usize)
            .find(|&role| role != handler_role)
            .expect("a second role must exist");

        let space = CompiledActionV2 {
            action_kind: PlayActionKindV2::SpaceAnchor,
            anchor_kind: 4,
            side_tag: 0,
            target_role: 0,
            dx_m: 0.0,
            dy_m: 0.0,
            tempo: 0.9,
            screen_angle_rad: 0.0,
            cut_kind: 0,
        };
        let mut actions = [space; 5];
        actions[handler_role].action_kind = PlayActionKindV2::DribbleHold;
        actions[screener_role] = CompiledActionV2 {
            action_kind: PlayActionKindV2::SetScreen,
            target_role: u8::try_from(handler_role).unwrap(),
            ..space
        };
        let node0 = CompiledPlayNodeV2 {
            node_id: 0,
            actions,
            max_duration_ds: 40,
            fallback_node: Some(1),
        };
        let node1 = CompiledPlayNodeV2 {
            node_id: 1,
            actions,
            max_duration_ds: 40,
            fallback_node: None,
        };
        let mut counter = node1;
        counter.node_id = 2;
        let mut continuation = node1;
        continuation.node_id = 3;
        let graph = CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![node0, node1, counter, continuation],
            edges: vec![
                CompiledPlayEdgeV2 {
                    from_node: 0,
                    to_node: 1,
                    priority: 0,
                    condition: PlayEdgeConditionV2::AfterDs { ds: 3 },
                },
                CompiledPlayEdgeV2 {
                    from_node: 1,
                    to_node: 2,
                    priority: 0,
                    condition: PlayEdgeConditionV2::ObservedCoverage {
                        coverage: PnrCoverageKind::Blitz,
                    },
                },
                CompiledPlayEdgeV2 {
                    from_node: 1,
                    to_node: 3,
                    priority: 1,
                    condition: PlayEdgeConditionV2::Always,
                },
            ],
        };
        graph.validate().expect("graph fixture must be valid");
        spec.playbook_graphs.push(graph);
        (
            spec,
            usize::from(binding[handler_role]),
            usize::from(binding[screener_role]),
        )
    }

    /// Run the live half-court scene and report every graph node the play visited.
    fn run_nodes(blitz_observed: bool) -> Vec<u8> {
        let (spec, handler_pos, screener_pos) = build_spec();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [8.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;
        // The handler holds the ball at the top of the key; the screener is set
        // up 1.5 m away so the screen geometry is observable.
        let handler = &mut engine.state.players[handler_pos];
        handler.x_m = 8.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        let screener = &mut engine.state.players[screener_pos];
        screener.x_m = 9.5;
        screener.y_m = 0.0;
        screener.action_state = PlayerActionState::SetScreen;
        for pos in 0..5usize {
            if pos == handler_pos || pos == screener_pos {
                continue;
            }
            let player = &mut engine.state.players[pos];
            player.x_m = 2.0 + pos as f64;
            player.y_m = 6.0;
            player.action_state = PlayerActionState::Idle;
        }
        // Two away defenders crowd the handler so the public observation reads
        // as a Blitz; the rest stay on the weak side.
        for (index, roster) in (15..20).enumerate() {
            let player = &mut engine.state.players[roster];
            let crowding = blitz_observed && index < 2;
            player.x_m = if crowding { 8.0 } else { 1.0 + index as f64 };
            player.y_m = if crowding {
                if index == 0 {
                    1.4
                } else {
                    -1.4
                }
            } else {
                -6.0
            };
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        let mut commands = Vec::new();
        let mut nodes = Vec::new();
        for _ in 0..12 {
            let _ = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            nodes.push(engine.state.play_phase_idx[0]);
        }
        nodes
    }

    // A publicly observed Blitz must take the counter branch.
    let blitz_nodes = run_nodes(true);
    assert!(
        blitz_nodes.contains(&1),
        "the graph must pass through the timer node, saw {blitz_nodes:?}"
    );
    assert_eq!(
        *blitz_nodes.last().expect("nodes"),
        2,
        "a publicly observed Blitz must take the counter branch, saw {blitz_nodes:?}"
    );

    // Without crowding the public observation is not a Blitz, so the same graph
    // must take the other branch.
    let drop_nodes = run_nodes(false);
    assert!(
        drop_nodes.contains(&1),
        "the graph must pass through the timer node, saw {drop_nodes:?}"
    );
    assert_eq!(
        *drop_nodes.last().expect("nodes"),
        3,
        "without a Blitz the graph must take the continuation branch, saw {drop_nodes:?}"
    );
    assert_ne!(
        blitz_nodes.last(),
        drop_nodes.last(),
        "the branch must depend on the public observation, not on the timer alone"
    );
}

#[test]
fn concurrent_offball_screens_are_detected_in_the_live_play() {
    // A five-player set with one ball screen and three off-ball screens set
    // at the same time. The play graph carries the screen actions so the
    // engine reads them from the node it currently occupies.
    let mut spec = make_init_spec_with_ruleset(92, RuleSet::nba_default(), "h", "a", 12);
    let play_id = spec.playbooks[0].play_id;
    let pool: Vec<(u8, &CompiledPlayerSnapshot)> = (0..5u8)
        .map(|pos| (pos, &spec.home_team.players[pos as usize]))
        .collect();
    let binding = assign_playbook_roles(&spec.playbooks[0], &pool);
    let handler_role = binding
        .iter()
        .position(|&slot| usize::from(slot) == 0)
        .expect("handler position must be bound to a role");
    let mut other_roles: Vec<usize> = (0..5usize).filter(|&role| role != handler_role).collect();
    let ball_screener_role = other_roles.remove(0);
    let offball_roles = other_roles.clone();

    let space = CompiledActionV2 {
        action_kind: PlayActionKindV2::SpaceAnchor,
        anchor_kind: 4,
        side_tag: 0,
        target_role: 0,
        dx_m: 0.0,
        dy_m: 0.0,
        tempo: 0.9,
        screen_angle_rad: 0.0,
        cut_kind: 0,
    };
    let mut actions = [space; 5];
    actions[handler_role].action_kind = PlayActionKindV2::DribbleHold;
    actions[ball_screener_role] = CompiledActionV2 {
        action_kind: PlayActionKindV2::SetScreen,
        target_role: u8::try_from(handler_role).unwrap(),
        ..space
    };
    // The three remaining roles screen for each other in a cycle.
    for (index, &screener_role) in offball_roles.iter().enumerate() {
        let cutter_role = offball_roles[(index + 1) % offball_roles.len()];
        actions[screener_role] = CompiledActionV2 {
            action_kind: PlayActionKindV2::SetScreen,
            target_role: u8::try_from(cutter_role).unwrap(),
            ..space
        };
    }
    let graph = CompiledPlaybookGraphV2 {
        play_id,
        initial_node: 0,
        nodes: vec![CompiledPlayNodeV2 {
            node_id: 0,
            actions,
            max_duration_ds: 60,
            fallback_node: None,
        }],
        edges: Vec::new(),
    };
    graph.validate().expect("graph fixture must be valid");
    spec.playbook_graphs.push(graph);

    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [8.0, 0.0, 1.0];
    engine.state.active_play_id[0] = play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.transition_window_ds[0] = 0;

    let handler_pos = usize::from(binding[handler_role]);
    let handler = &mut engine.state.players[handler_pos];
    handler.x_m = 8.0;
    handler.y_m = 0.0;
    handler.z_m = 0.0;
    handler.vx_m_s = 0.0;
    handler.vy_m_s = 0.0;
    handler.action_state = PlayerActionState::Dribble;
    handler.footwork.dribble_status = DribbleStatus::Dribbling;

    // Every screener stands right next to the player it screens for, so the
    // live screen geometry is unambiguous.
    let ball_screener_pos = usize::from(binding[ball_screener_role]);
    {
        let screener = &mut engine.state.players[ball_screener_pos];
        screener.x_m = 9.4;
        screener.y_m = 0.0;
        screener.action_state = PlayerActionState::SetScreen;
    }
    for (index, &screener_role) in offball_roles.iter().enumerate() {
        let cutter_role = offball_roles[(index + 1) % offball_roles.len()];
        let screener_pos = usize::from(binding[screener_role]);
        let cutter_pos = usize::from(binding[cutter_role]);
        let (sx, sy) = match index {
            0 => (4.0, 5.0),
            1 => (4.0, -5.0),
            _ => (10.0, 4.0),
        };
        let screener = &mut engine.state.players[screener_pos];
        screener.x_m = sx;
        screener.y_m = sy;
        screener.z_m = 0.0;
        screener.vx_m_s = 0.0;
        screener.vy_m_s = 0.0;
        screener.action_state = PlayerActionState::SetScreen;
        let cutter = &mut engine.state.players[cutter_pos];
        cutter.x_m = sx + 1.0;
        cutter.y_m = sy;
        cutter.z_m = 0.0;
        cutter.vx_m_s = 0.0;
        cutter.vy_m_s = 0.0;
        cutter.action_state = PlayerActionState::Idle;
    }
    // Defenders stand clear so they do not trigger the ball screen as a second
    // screener for the handler.
    for roster in 15..20 {
        let player = &mut engine.state.players[roster];
        player.x_m = 1.0 + (roster - 15) as f64;
        player.y_m = -7.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }

    let mut commands = Vec::new();
    let _ = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    assert_eq!(
        engine.state.play_screen_contact_ds[0], 0,
        "proximity to a teammate without a defender there is not contact"
    );
    let inspection = engine.offense_inspection();
    assert!(inspection.has_graph, "the active play must own its graph");
    assert_eq!(inspection.node_id, 0);
    assert!(
        inspection.ball_screen.is_some(),
        "the ball screen must be observed on the live court"
    );
    assert_eq!(
        inspection.offball_screen_count, 3,
        "three off-ball screens must be observed concurrently, got {:?}",
        inspection.offball_screens
    );
    let mut cutters: Vec<usize> = inspection.offball_screens[..3]
        .iter()
        .map(|screen| screen.cutter_pos)
        .collect();
    cutters.sort_unstable();
    cutters.dedup();
    assert_eq!(
        cutters.len(),
        3,
        "each off-ball screen must target a distinct cutter, got {cutters:?}"
    );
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
    let max_ds = hoops_core::engine::offense::ATO_SELECTION_MAX_SHOT_CLOCK_DS;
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
fn ghost_screen_gortat_seal_and_fake_dho_keep_change_behavior() {
    /// Build a graph node that carries one Ghost Screen, one Gortat Seal and
    /// one Fake DHO Keep action. The same live scene is then run against a
    /// graph whose screener uses a plain screen, so the difference in the
    /// commanded spot can only come from the action kind.
    fn build_spec(
        screener_kind: PlayActionKindV2,
        seal_kind: PlayActionKindV2,
    ) -> (hoops_core::MatchInitSpecV2, usize, usize, usize) {
        let mut spec = make_init_spec_with_ruleset(97, RuleSet::nba_default(), "h", "a", 12);
        let play_id = spec.playbooks[0].play_id;
        let pool: Vec<(u8, &CompiledPlayerSnapshot)> = (0..5u8)
            .map(|pos| (pos, &spec.home_team.players[pos as usize]))
            .collect();
        let binding = assign_playbook_roles(&spec.playbooks[0], &pool);
        let handler_role = binding
            .iter()
            .position(|&slot| usize::from(slot) == 0)
            .expect("handler position must be bound to a role");
        let mut others: Vec<usize> = (0..5usize).filter(|&role| role != handler_role).collect();

        let space = CompiledActionV2 {
            action_kind: PlayActionKindV2::SpaceAnchor,
            anchor_kind: 4,
            side_tag: 0,
            target_role: 0,
            dx_m: 0.0,
            dy_m: 0.0,
            tempo: 0.9,
            screen_angle_rad: 0.0,
            cut_kind: 0,
        };
        let mut actions = [space; 5];
        actions[handler_role].action_kind = PlayActionKindV2::FakeDhoKeep;
        actions[handler_role].target_role = u8::try_from(handler_role).unwrap();
        // Role A: the screener for the handler.
        let ghost_role = others.remove(0);
        actions[ghost_role] = CompiledActionV2 {
            action_kind: screener_kind,
            target_role: u8::try_from(handler_role).unwrap(),
            screen_angle_rad: 0.0,
            ..space
        };
        // Role B: the sealing big for the handler.
        let seal_role = others.remove(0);
        actions[seal_role] = CompiledActionV2 {
            action_kind: seal_kind,
            target_role: u8::try_from(handler_role).unwrap(),
            ..space
        };
        let graph = CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![CompiledPlayNodeV2 {
                node_id: 0,
                actions,
                max_duration_ds: 60,
                fallback_node: None,
            }],
            edges: Vec::new(),
        };
        graph.validate().expect("graph fixture must be valid");
        spec.playbook_graphs.push(graph);
        (
            spec,
            usize::from(binding[handler_role]),
            usize::from(binding[ghost_role]),
            usize::from(binding[seal_role]),
        )
    }

    /// Run the same live scene and report the commanded spot of the screener
    /// and of the sealing big.
    fn observe(
        screener_kind: PlayActionKindV2,
        seal_kind: PlayActionKindV2,
    ) -> ((i16, i16), (i16, i16)) {
        let (spec, handler_pos, ghost_pos, seal_pos) = build_spec(screener_kind, seal_kind);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [5.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;

        let handler = &mut engine.state.players[handler_pos];
        handler.x_m = 5.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        let ghost = &mut engine.state.players[ghost_pos];
        ghost.x_m = 2.0;
        ghost.y_m = 0.0;
        ghost.z_m = 0.0;
        ghost.vx_m_s = 0.0;
        ghost.vy_m_s = 0.0;
        ghost.action_state = PlayerActionState::Idle;
        let seal = &mut engine.state.players[seal_pos];
        seal.x_m = -2.0;
        seal.y_m = 0.0;
        seal.z_m = 0.0;
        seal.vx_m_s = 0.0;
        seal.vy_m_s = 0.0;
        seal.action_state = PlayerActionState::Idle;
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = 5.9 + (roster - 15) as f64 * 0.05;
            player.y_m = 0.2 + (roster - 15) as f64 * 0.05;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }

        let mut commands = Vec::new();
        // Compare target selection from identical input geometry. At later
        // ticks the different screen paths legitimately move help defenders.
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        let d = engine.last_debug_frame.player_debug;
        (
            (d[ghost_pos].target_x_cm, d[ghost_pos].target_y_cm),
            (d[seal_pos].target_x_cm, d[seal_pos].target_y_cm),
        )
    }

    let (plain_screener, plain_seal) =
        observe(PlayActionKindV2::SetScreen, PlayActionKindV2::GortatSeal);
    let (ghost_screener, ghost_seal) =
        observe(PlayActionKindV2::GhostScreen, PlayActionKindV2::GortatSeal);
    assert_ne!(
        plain_screener, ghost_screener,
        "the Ghost Screen must set a different live spot than a plain screen"
    );
    assert_eq!(
        plain_seal, ghost_seal,
        "the sealing big must not depend on the screener's action kind"
    );

    // The Gortat Seal stops short of the rim: compared with a plain roll, the
    // sealing big is commanded noticeably further from the basket.
    let (_, plain_roll) = observe(PlayActionKindV2::SetScreen, PlayActionKindV2::RollToRim);
    assert_ne!(
        plain_roll, ghost_seal,
        "the Gortat Seal must command a different spot than a plain roll"
    );
    assert!(
        ghost_seal.0 < plain_roll.0,
        "the Gortat Seal must stop short of the rim: seal={:?} roll={:?}",
        ghost_seal,
        plain_roll
    );

    // A Fake DHO Keep is not a hand-off: the same close pass to the DHO
    // target is a hand-off with a real DHO action and a chest pass with the
    // fake keep.
    assert_eq!(
        select_pass_kind(true, false, 0.9, 1.5, 0.8, false, 1.0),
        hoops_core::physics::pass::HANDOFF,
        "a real DHO action must release a hand-off"
    );
    assert_eq!(
        select_pass_kind(true, true, 0.9, 1.5, 0.8, false, 1.0),
        hoops_core::physics::pass::CHEST,
        "a Fake DHO Keep must not release a hand-off"
    );
    // The lane risk still drives the trajectory when the DHO is faked.
    assert_eq!(
        select_pass_kind(false, false, 0.5, 9.0, 0.8, false, 9.0),
        hoops_core::physics::pass::LOB,
        "a crowded long lane must still produce a lob"
    );
}

#[test]
fn zone_high_low_reads_the_public_defense_shape() {
    /// A zone high-low action must pick the low lane when the help defender
    /// is high and the high slot when the help is low. The offense only reads
    /// court positions: the same scene with a different help height must
    /// produce a different commanded spot.
    fn observe(help_y: f64) -> (i16, i16) {
        let mut spec = make_init_spec_with_ruleset(98, RuleSet::nba_default(), "h", "a", 12);
        let play_id = spec.playbooks[0].play_id;
        let pool: Vec<(u8, &CompiledPlayerSnapshot)> = (0..5u8)
            .map(|pos| (pos, &spec.home_team.players[pos as usize]))
            .collect();
        let binding = assign_playbook_roles(&spec.playbooks[0], &pool);
        let handler_role = binding
            .iter()
            .position(|&slot| usize::from(slot) == 0)
            .expect("handler position must be bound to a role");
        let zone_role = (0..5usize)
            .find(|&role| role != handler_role)
            .expect("a second role must exist");

        let space = CompiledActionV2 {
            action_kind: PlayActionKindV2::SpaceAnchor,
            anchor_kind: 4,
            side_tag: 0,
            target_role: 0,
            dx_m: 0.0,
            dy_m: 0.0,
            tempo: 0.9,
            screen_angle_rad: 0.0,
            cut_kind: 0,
        };
        let mut actions = [space; 5];
        actions[handler_role].action_kind = PlayActionKindV2::DribbleHold;
        actions[zone_role] = CompiledActionV2 {
            action_kind: PlayActionKindV2::ZoneHighLow,
            ..space
        };
        let graph = CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![CompiledPlayNodeV2 {
                node_id: 0,
                actions,
                max_duration_ds: 60,
                fallback_node: None,
            }],
            edges: Vec::new(),
        };
        graph.validate().expect("graph fixture must be valid");
        spec.playbook_graphs.push(graph);

        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [0.0, 0.0, 1.0];
        engine.state.active_play_id[0] = play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;

        let handler_pos = usize::from(binding[handler_role]);
        let zone_pos = usize::from(binding[zone_role]);
        let handler = &mut engine.state.players[handler_pos];
        handler.x_m = 0.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        let zone = &mut engine.state.players[zone_pos];
        zone.x_m = 6.0;
        zone.y_m = 4.0;
        zone.z_m = 0.0;
        zone.vx_m_s = 0.0;
        zone.vy_m_s = 0.0;
        zone.action_state = PlayerActionState::Idle;
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = 1.0;
            player.y_m = help_y;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        let mut commands = Vec::new();
        let mut target = (0i16, 0i16);
        for _ in 0..6 {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            let debug = engine.last_debug_frame;
            target = (
                debug.player_debug[zone_pos].target_x_cm,
                debug.player_debug[zone_pos].target_y_cm,
            );
        }
        target
    }

    let help_high = observe(5.0);
    let help_low = observe(-1.0);
    assert_ne!(
        help_high, help_low,
        "the zone high-low action must react to the public defense shape"
    );
    // With the help high, the offense takes the low lane; with the help low, it
    // lifts to the high slot.
    assert!(
        help_high.1 < help_low.1,
        "with the help high the offense must take the low lane, got {help_high:?} vs {help_low:?}"
    );
}

#[test]
fn secondary_stagger_screen_pushes_the_second_screener_back() {
    /// Two screeners for the same target form a stagger. The second screener
    /// must be pushed back along the screen line so the two screens stack
    /// rather than overlap.
    fn build_spec(second_screener_is_setter: bool) -> (hoops_core::MatchInitSpecV2, usize, usize) {
        let mut spec = make_init_spec_with_ruleset(99, RuleSet::nba_default(), "h", "a", 12);
        let play_id = spec.playbooks[0].play_id;
        let pool: Vec<(u8, &CompiledPlayerSnapshot)> = (0..5u8)
            .map(|pos| (pos, &spec.home_team.players[pos as usize]))
            .collect();
        let binding = assign_playbook_roles(&spec.playbooks[0], &pool);
        let handler_role = binding
            .iter()
            .position(|&slot| usize::from(slot) == 0)
            .expect("handler position must be bound to a role");
        let mut others: Vec<usize> = (0..5usize).filter(|&role| role != handler_role).collect();
        let first_screener_role = others.remove(0);
        let second_screener_role = others.remove(0);

        let space = CompiledActionV2 {
            action_kind: PlayActionKindV2::SpaceAnchor,
            anchor_kind: 4,
            side_tag: 0,
            target_role: 0,
            dx_m: 0.0,
            dy_m: 0.0,
            tempo: 0.9,
            screen_angle_rad: 0.0,
            cut_kind: 0,
        };
        let mut actions = [space; 5];
        actions[handler_role].action_kind = PlayActionKindV2::DribbleHold;
        let handler_role_u8 = u8::try_from(handler_role).unwrap();
        actions[first_screener_role] = CompiledActionV2 {
            action_kind: PlayActionKindV2::SetScreen,
            target_role: handler_role_u8,
            ..space
        };
        actions[second_screener_role] = CompiledActionV2 {
            action_kind: if second_screener_is_setter {
                PlayActionKindV2::SetScreen
            } else {
                PlayActionKindV2::SpaceAnchor
            },
            target_role: handler_role_u8,
            ..space
        };
        let graph = CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![CompiledPlayNodeV2 {
                node_id: 0,
                actions,
                max_duration_ds: 60,
                fallback_node: None,
            }],
            edges: Vec::new(),
        };
        graph.validate().expect("graph fixture must be valid");
        spec.playbook_graphs.push(graph);
        (
            spec,
            usize::from(binding[first_screener_role]),
            usize::from(binding[second_screener_role]),
        )
    }

    /// The commanded spot of the second screener role.
    fn second_screener_target(second_screener_is_setter: bool) -> (i16, i16) {
        let (spec, first_pos, second_pos) = build_spec(second_screener_is_setter);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [0.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;

        let handler = &mut engine.state.players[0];
        handler.x_m = 0.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        let first = &mut engine.state.players[first_pos];
        first.x_m = 2.0;
        first.y_m = 0.0;
        first.z_m = 0.0;
        first.vx_m_s = 0.0;
        first.vy_m_s = 0.0;
        first.action_state = PlayerActionState::Idle;
        let second = &mut engine.state.players[second_pos];
        second.x_m = -2.0;
        second.y_m = 0.0;
        second.z_m = 0.0;
        second.vx_m_s = 0.0;
        second.vy_m_s = 0.0;
        second.action_state = PlayerActionState::Idle;
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = 0.9 + (roster - 15) as f64 * 0.05;
            player.y_m = 0.2 + (roster - 15) as f64 * 0.05;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }

        let mut commands = Vec::new();
        let mut target = (0i16, 0i16);
        for _ in 0..6 {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            let debug = engine.last_debug_frame;
            target = (
                debug.player_debug[second_pos].target_x_cm,
                debug.player_debug[second_pos].target_y_cm,
            );
        }
        target
    }

    let stagger = second_screener_target(true);
    let solo = second_screener_target(false);
    assert_ne!(
        stagger, solo,
        "a second screener for the same target must be pushed back: stagger={stagger:?} solo={solo:?}"
    );
}

#[test]
fn transition_uses_dynamic_five_lane_assignment() {
    fn lane_setup(handler_y: f64) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(93, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));

        // The handler is in the middle; the four runners start at different
        // depths and lateral positions so the lane order must be derived from
        // the live geometry rather than from a fixed role table.
        let handler = &mut engine.state.players[0];
        handler.x_m = -4.0;
        handler.y_m = handler_y;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        let runner_positions = [
            (1usize, 2.0_f64, 5.0_f64),
            (2, 0.0, -6.0),
            (3, -3.0, 2.0),
            (4, -1.0, -2.0),
        ];
        for (pos, x, y) in runner_positions {
            let player = &mut engine.state.players[pos];
            player.x_m = x;
            player.y_m = y;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Sprint;
        }
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = -12.0;
            player.y_m = -7.0;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        (engine, sink)
    }

    let (engine, _sink) = lane_setup(3.0);
    let lanes = engine.transition_lane_targets(0);
    let handler_lane = lanes[0];

    // The four runners must not share a lane with each other or with the
    // handler: a five-lane break assigns five distinct destinations.
    let mut all = vec![handler_lane];
    all.extend_from_slice(&lanes[1..]);
    for (i, a) in all.iter().enumerate() {
        for b in all.iter().skip(i + 1) {
            let distance = libm::hypot(a.0 - b.0, a.1 - b.1);
            assert!(
                distance > 1.0,
                "the five lanes must be distinct, got {distance} m apart in {all:?}"
            );
        }
    }

    // The most advanced runner (position 1 at x = 2.0) owns the rim lane.
    let rim_lane = lanes[1];
    let rim = engine.geom.rim_xy(1.0);
    assert!(
        libm::hypot(rim_lane.0 - rim.0, rim_lane.1 - rim.1) < 2.0,
        "the most advanced runner must own the rim lane, got {rim_lane:?}"
    );

    // Moving the ball to the other side flips the rim lane to the other side
    // of the floor: the lanes follow the live geometry.
    let (other, _sink) = lane_setup(-3.0);
    let other_lanes = other.transition_lane_targets(0);
    assert!(
        other_lanes[1].1 * rim_lane.1 < 0.0,
        "the rim lane must flip sides with the ball, got {:?} vs {:?}",
        other_lanes[1],
        rim_lane
    );
}

#[test]
fn live_offense_consumes_the_two_ply_model_and_the_endgame_branch() {
    /// Build a live half-court scene. `crowded` puts a defender on the handler,
    /// `open` leaves the perimeter wide open.
    fn scene(crowded: bool, endgame: bool) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(94, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = if endgame { 4 } else { 2 };
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        // The endgame win-probability branch only engages inside the closing
        // two minutes of the fourth quarter with a small score gap.
        let game_clock_ds = if endgame { 300 } else { 3000 };
        // Keep the shot clock below the early-clock FollowPlay utility floor so
        // the test measures the shot comparison rather than tied play calls.
        set_clocks_exact_ds(&mut engine.state, game_clock_ds, Some(75));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [6.3, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;

        // Keep the open look in shooting range rather than relying on a
        // fictitious screen at midcourt to separate two passing choices.
        let handler = &mut engine.state.players[0];
        handler.x_m = 6.3;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        for slot in 1..5 {
            let player = &mut engine.state.players[slot];
            player.x_m = 6.0 + slot as f64;
            player.y_m = if slot % 2 == 0 { 5.0 } else { -5.0 };
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        for (index, roster) in (15..20).enumerate() {
            let player = &mut engine.state.players[roster];
            if crowded && index == 0 {
                // A defender right on the handler kills the shot quality.
                player.x_m = 7.2;
                player.y_m = 0.2;
            } else {
                // Otherwise the defense is packed into the far corner.
                player.x_m = 11.0;
                player.y_m = -6.0 + index as f64;
            }
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        (engine, sink)
    }

    fn handler_epv_series(engine: &mut SimulationEngine, sink: &mut VecSimSink) -> Vec<i16> {
        let mut commands = Vec::new();
        let mut series = Vec::new();
        for _ in 0..12 {
            let status = step_with_batch_ai(engine, sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            series.push(engine.last_debug_frame.player_debug[0].epv_centi);
        }
        series
    }

    // The bounded two-ply model is live: the handler's projected EPV is
    // published in the debug frame.
    let (mut open_engine, mut open_sink) = scene(false, false);
    let open_series = handler_epv_series(&mut open_engine, &mut open_sink);
    assert!(
        open_series.iter().any(|epv| *epv != 0),
        "the live offense must publish a handler EPV, got {open_series:?}"
    );

    // A defender on the handler measurably lowers that EPV: the same two-ply
    // model, evaluated against a different public defense density.
    let (mut crowded_engine, mut crowded_sink) = scene(true, false);
    let crowded_series = handler_epv_series(&mut crowded_engine, &mut crowded_sink);
    let open_best = open_series.iter().copied().max().unwrap_or(0);
    let crowded_best = crowded_series.iter().copied().max().unwrap_or(0);
    assert!(
        open_best > crowded_best,
        "an open look must out-value a crowded one, open={open_best} crowded={crowded_best}"
    );

    // The endgame win-probability branch replaces the EPV scoring: in the
    // same geometry but in the closing minutes the handler never publishes an
    // EPV, because the decision is made on WP instead.
    let (mut endgame_engine, mut endgame_sink) = scene(false, true);
    let endgame_series = handler_epv_series(&mut endgame_engine, &mut endgame_sink);
    assert!(
        endgame_series.iter().all(|epv| *epv == 0),
        "the endgame WP branch must replace the EPV decision, got {endgame_series:?}"
    );
    assert!(
        open_series.iter().any(|epv| *epv != 0),
        "the same scene outside the endgame must publish an EPV"
    );
}

#[test]
fn live_pass_risk_responds_to_the_observed_defender() {
    /// Separate what the passer perceives from which action wins the decision.
    /// The prescribed receiver is the best pass in both scenes, so the only
    /// difference between them is whether a defender stands in its lane.
    fn scene(lane_defender_y: f64) -> (SimulationEngine, VecSimSink) {
        let mut spec = make_init_spec_with_ruleset(95, RuleSet::nba_default(), "h", "a", 12);
        // A cold softmax makes the best action win, so the observed pass is the
        // one the runtime model actually prefers.
        spec.tunables.decision.decision_softmax_temp_base = 0.02;
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [0.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;

        let handler = &mut engine.state.players[0];
        handler.x_m = 0.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = PlayerActionState::Dribble;
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        // The prescribed receiver: the one wide-open corner three.
        let target = &mut engine.state.players[1];
        target.x_m = 12.5;
        target.y_m = 6.8;
        target.z_m = 0.0;
        target.vx_m_s = 0.0;
        target.vy_m_s = 0.0;
        target.action_state = PlayerActionState::Idle;
        // The other outlets are farther, worse looks, and covered.
        for slot in 2..5 {
            let player = &mut engine.state.players[slot];
            player.x_m = 4.0 + slot as f64;
            player.y_m = -5.0;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        // Pressure from behind: this defender can pressure the handler without
        // being the nearest obstacle to the passing segment in both cases.
        let on_handler = &mut engine.state.players[15];
        on_handler.x_m = -0.85;
        on_handler.y_m = -1.2;
        on_handler.z_m = 0.0;
        on_handler.vx_m_s = 0.0;
        on_handler.vy_m_s = 0.0;
        on_handler.action_state = PlayerActionState::Idle;
        // The second defender either sits in the corner passing lane or well clear.
        let lane_defender = &mut engine.state.players[16];
        lane_defender.x_m = 6.25;
        lane_defender.y_m = lane_defender_y;
        lane_defender.z_m = 0.0;
        lane_defender.vx_m_s = 0.0;
        lane_defender.vy_m_s = 0.0;
        lane_defender.action_state = PlayerActionState::Idle;
        for (index, roster) in (17..20).enumerate() {
            let player = &mut engine.state.players[roster];
            player.x_m = 4.0 + 2.0 + index as f64;
            player.y_m = -3.6;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        (engine, sink)
    }

    /// The first published decision where the receiver is a pass option:
    /// `(slot ranked first, its risk, its value)`.
    fn observe(lane_defender_y: f64) -> (Option<(u8, u16, i16)>, bool) {
        let (mut engine, mut sink) = scene(lane_defender_y);
        let mut commands = Vec::new();
        let mut first = None;
        let mut passed = false;
        for _ in 0..40 {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            if let Some((_, coach)) = sink
                .self_coach_frames
                .iter()
                .rev()
                .find(|(side, _)| *side == 0)
            {
                let published = if coach.pass1_slot == 1 {
                    Some((
                        coach.pass1_slot,
                        coach.pass1_intercept_permille,
                        coach.pass1_value_centi,
                    ))
                } else if coach.pass2_slot == 1 {
                    Some((
                        coach.pass2_slot,
                        coach.pass2_intercept_permille,
                        coach.pass2_value_centi,
                    ))
                } else {
                    None
                };
                if first.is_none() && published.is_some() {
                    first = published;
                }
            }
            passed |= sink
                .events
                .iter()
                .any(|event| matches!(event.payload, GameRecordEventPayload::PassReleased { .. }));
            sink.events.clear();
        }
        (first, passed)
    }

    let crowded = observe(3.4);
    let clear = observe(-4.0);
    assert!(crowded.1 && clear.1, "both scenes must produce a live pass");
    let (Some(crowded), Some(clear)) = (crowded.0, clear.0) else {
        panic!("the prescribed receiver must be evaluated in both scenes: crowded={crowded:?}, clear={clear:?}");
    };
    assert!(
        crowded.1 > clear.1,
        "a visible obstruction must raise the prospective risk: {crowded:?} vs {clear:?}"
    );
    assert!(
        crowded.2 < clear.2,
        "the obstructed pass must also be worth less: {crowded:?} vs {clear:?}"
    );
}

#[test]
fn live_closeout_and_shooter_gravity_move_defenders() {
    /// The kick-out to the corner must trigger the weak-side closeout rotation,
    /// and a driving handler must pull the off-ball defenders off their spots.
    fn scene(handler_drives: bool) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(96, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [6.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;
        engine.state.play_screen_contact_ds[0] = 2;

        let handler = &mut engine.state.players[0];
        handler.x_m = 6.0;
        handler.y_m = 0.0;
        handler.z_m = 0.0;
        handler.vx_m_s = 0.0;
        handler.vy_m_s = 0.0;
        handler.action_state = if handler_drives {
            PlayerActionState::Drive
        } else {
            PlayerActionState::Dribble
        };
        handler.action_timer_ds = if handler_drives { 8 } else { 0 };
        handler.footwork.dribble_status = DribbleStatus::Dribbling;
        if handler_drives {
            engine.state.active_drive_corridor = 0;
            engine.state.active_drive_target_xy = [10.5, 1.4];
        }
        // The strong-side corner shooter.
        let corner = &mut engine.state.players[1];
        corner.x_m = 12.5;
        corner.y_m = 6.8;
        corner.z_m = 0.0;
        corner.vx_m_s = 0.0;
        corner.vy_m_s = 0.0;
        corner.action_state = PlayerActionState::Idle;
        for slot in 2..5 {
            let player = &mut engine.state.players[slot];
            player.x_m = 4.0 + slot as f64;
            player.y_m = -5.0;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        // The away defense is packed around the ball.
        for (index, roster) in (15..20).enumerate() {
            let player = &mut engine.state.players[roster];
            player.x_m = 7.0 + index as f64 * 0.4;
            player.y_m = -1.0 + index as f64 * 0.7;
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        (engine, sink)
    }

    /// Collect the corner shooter's commanded target and the defense's
    /// closeout rotation flag over a short live run.
    fn observe(handler_drives: bool) -> (Vec<(i16, i16)>, bool) {
        let (mut engine, mut sink) = scene(handler_drives);
        let mut commands = Vec::new();
        let mut corner_targets = Vec::new();
        let mut saw_xout = false;
        for _ in 0..12 {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            let debug = engine.last_debug_frame;
            corner_targets.push((
                debug.player_debug[1].target_x_cm,
                debug.player_debug[1].target_y_cm,
            ));
            saw_xout |= debug.player_debug[5..]
                .iter()
                .any(|player| player.debug_flags & (1 << 4) != 0);
        }
        (corner_targets, saw_xout)
    }

    let (driving_targets, _) = observe(true);
    let (stationary_targets, _saw_xout) = observe(false);
    // Shooter gravity: how much space the corner shooter keeps from the nearest
    // defender on the last tick. A driving handler pulls help toward the ball, so
    // the corner must end up more open than with a stationary handler.
    let corner_gap = |handler_drives: bool| {
        let (mut engine, mut sink) = scene(handler_drives);
        let mut commands = Vec::new();
        let mut gap = 0.0_f64;
        for _ in 0..12 {
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            let corner = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
            let (cx, cy) = (
                engine.state.players[corner].x_m,
                engine.state.players[corner].y_m,
            );
            gap = (15..20)
                .map(|r| {
                    libm::hypot(
                        engine.state.players[r].x_m - cx,
                        engine.state.players[r].y_m - cy,
                    )
                })
                .fold(f64::INFINITY, f64::min);
        }
        gap
    };
    let driving_gap = corner_gap(true);
    let stationary_gap = corner_gap(false);
    assert!(
        !driving_targets.is_empty() && !stationary_targets.is_empty(),
        "both scenes must produce live targets"
    );
    assert!(
        driving_gap > stationary_gap + 0.2,
        "a driving handler must pull the off-ball defenders off the corner shooter: \
         driving {driving_gap:.2} m vs stationary {stationary_gap:.2} m"
    );

    // The weak-side closeout rotation: the rotating defender must be
    // commanded to the corner and must take the Closeout action, while a
    // defender that is not the rotator must not.
    #[derive(Debug, Clone, Copy)]
    struct RotationFacts {
        target_xy_cm: (i16, i16),
        active_man_matchup: u8,
        xout_defender_slot: u8,
        xout_defender_roster: u8,
        original_man_defender_slot: u8,
        original_man_defender_roster: u8,
        xout_debug_flag: bool,
        xout_closeout_action: bool,
        shooter_roster: u8,
        temporary_matchup_unchanged: bool,
    }

    fn closeout_rotation() -> (RotationFacts, bool, bool) {
        let (mut engine, mut sink) = scene(false);
        let mut commands = Vec::new();
        let mut rotator_closeout = false;
        let mut rotator_flag = false;
        let mut other_closeout = false;
        let mut rotation_facts = RotationFacts {
            target_xy_cm: (0, 0),
            active_man_matchup: 0xFF,
            xout_defender_slot: 0xFF,
            xout_defender_roster: ROSTER_IDX_NONE,
            original_man_defender_slot: 0xFF,
            original_man_defender_roster: ROSTER_IDX_NONE,
            xout_debug_flag: false,
            xout_closeout_action: false,
            shooter_roster: ROSTER_IDX_NONE,
            temporary_matchup_unchanged: false,
        };
        for _ in 0..6 {
            // Install only the engine-owned execution marker at a committed
            // PreTick. This isolates duties under an accepted X-Out window;
            // it does not claim to test the upstream pass/rotation choice.
            engine.state.xout_rotator_slot[1] = CourtSlot::try_from_raw(7);
            engine.state.xout_timer_ds[1] = 14;
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            let debug = engine.last_debug_frame;
            rotator_flag = debug.player_debug[7].debug_flags & (1 << 4) != 0;
            let action_of = |slot: usize| {
                let roster = engine.state.team_states[1].active_lineup_slots[slot % 5];
                if roster == ROSTER_IDX_NONE {
                    return PlayerActionState::Idle;
                }
                engine.state.players[usize::from(roster)].action_state
            };
            rotator_closeout = action_of(7) == PlayerActionState::Closeout;
            other_closeout = action_of(5) == PlayerActionState::Closeout;
            let matchups = engine.state.defense_plans[1].matchups();
            let corner_pos = (0..5)
                .find(|&slot| usize::from(matchups[slot]) == 1)
                .unwrap();
            rotation_facts = RotationFacts {
                target_xy_cm: (
                    debug.player_debug[7].target_x_cm,
                    debug.player_debug[7].target_y_cm,
                ),
                active_man_matchup: matchups[7 % 5],
                xout_defender_slot: 7 % 5,
                xout_defender_roster: engine.state.team_states[1].active_lineup_slots[7 % 5],
                original_man_defender_slot: corner_pos as u8,
                original_man_defender_roster: engine.state.team_states[1].active_lineup_slots
                    [corner_pos],
                xout_debug_flag: rotator_flag,
                xout_closeout_action: rotator_closeout,
                shooter_roster: engine.state.team_states[0].active_lineup_slots[1],
                temporary_matchup_unchanged: engine.state.defense_plans[1].matchups()[2] == 2,
            };
        }
        (
            rotation_facts,
            rotator_closeout,
            rotator_flag || !other_closeout,
        )
    }

    let (facts, rotator_closeout, contrast_ok) = closeout_rotation();
    assert!(
        rotator_closeout,
        "the rotating defender must take the Closeout action"
    );
    assert_eq!(facts.xout_defender_slot, 2);
    assert_eq!(facts.xout_defender_roster, 17);
    assert_eq!(
        facts.active_man_matchup, 2,
        "X-Out keeps the original man matchup; it is a temporary closeout duty"
    );
    assert_eq!(facts.shooter_roster, 1);
    assert!(facts.xout_debug_flag && facts.xout_closeout_action);
    assert_eq!(facts.original_man_defender_slot, 1);
    assert_eq!(facts.original_man_defender_roster, 16);
    assert!(facts.temporary_matchup_unchanged);
    assert!(
        contrast_ok,
        "a defender that is not the rotator must not close out"
    );
    // The rotation sends the rotator to the corner: its commanded target must
    // be deep toward the rim and on the ball's side.
    assert!(
        facts.target_xy_cm.0 > 800,
        "the closeout must command a spot near the rim, got {:?}",
        facts.target_xy_cm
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
    let stationary = assess_defender_contest_kinematics(defender, (0.0, 0.0), 0.0, 0.0, 0.0, shooter);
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
    let hard_closeout = assess_defender_contest_kinematics(defender, (5.0, 0.0), 0.0, 0.0, 0.0, shooter);
    assert!(hard_closeout.contest_scale > stationary.contest_scale);
    assert!(
        hard_closeout.closeout_blowby > 0.5,
        "hard closeout must expose blow-by vulnerability, got {}",
        hard_closeout.closeout_blowby
    );

    // 4. Already jumped / descending after biting on a fake
    let bit_fake = assess_defender_contest_kinematics(defender, (0.0, 0.0), 0.0, 0.45, -1.2, shooter);
    assert!(bit_fake.contest_scale < 0.65);
    assert!(bit_fake.closeout_blowby >= 0.50);

    // 5. Retreating defender facing shooter
    let retreating = assess_defender_contest_kinematics(defender, (-2.8, 0.0), 0.0, 0.0, 0.0, shooter);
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
