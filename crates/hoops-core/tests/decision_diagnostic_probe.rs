mod common;

use hoops_core::*;

#[test]
fn decision_diagnostic_probe_preserves_exact_rolling_hash_and_captures_five_stages() {
    let mut spec = common::make_init_spec_with_ruleset(
        42,
        RuleSet::nba_default(),
        "boston_five_out",
        "mile_high_hub",
        12,
    );
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    spec.shot_kinematics = Some(ShotKinematicsConfigV1::default());

    let run_ticks = 600usize;

    // 1. Baseline run with diagnostic probe OFF.
    let mut sink_off = VecSimSink::default();
    let mut eng_off = SimulationEngine::new(&spec, &mut sink_off).expect("init engine off");
    let mut cmds_off = Vec::new();
    for _ in 0..run_ticks {
        let st = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    // 2. Probed run with diagnostic probe ON across the entire window.
    let mut sink_on = VecSimSink::default();
    let mut eng_on = SimulationEngine::new(&spec, &mut sink_on).expect("init engine on");
    eng_on.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 1,
        to_tick: run_ticks as u32,
        player_roster_idx: None,
        max_candidates: 5,
    });
    let mut cmds_on = Vec::new();
    let mut post_step_kinematics: std::collections::BTreeMap<(u32, u8), (f64, f64)> =
        std::collections::BTreeMap::new();
    for _ in 0..run_ticks {
        let st = step_with_batch_ai(&mut eng_on, &mut sink_on, &mut cmds_on);
        let completed_tick = eng_on.state.sim_tick.saturating_sub(1);
        for side in 0..2 {
            for &r in &eng_on.state.team_states[side].active_lineup_slots {
                if r != ROSTER_IDX_NONE {
                    let p = &eng_on.state.players[usize::from(r)];
                    post_step_kinematics.insert(
                        (completed_tick, r),
                        (libm::hypot(p.vx_m_s, p.vy_m_s), p.facing_rad),
                    );
                }
            }
        }
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    // CRITICAL: Bit-for-bit rolling hash & per-tick hash trace equality.
    assert_eq!(
        eng_off.last_hashes, eng_on.last_hashes,
        "enabling DecisionDiagnosticProbe must never alter state/event/rolling hashes"
    );
    assert_eq!(
        sink_off.hashes, sink_on.hashes,
        "every single tick's rolling hash must match bit-for-bit with probe ON vs OFF"
    );

    // Verify all 5 stages are populated on evaluated ticks and Stage 5 invariants hold.
    let records = eng_on.diagnostic_records();
    assert!(
        !records.is_empty(),
        "diagnostic probe must capture ball-handler records in the 600-tick window"
    );
    let evaluated: Vec<&DecisionDiagnosticRecord> = records
        .iter()
        .filter(|r| r.decision.window_state == "open" || r.decision.window_state == "evaluated")
        .collect();
    assert!(
        !evaluated.is_empty(),
        "expected at least one fully evaluated 5-stage decision record"
    );
    let mut observed_pre_exec_kinematics_distinct_from_post = false;
    for rec in &evaluated {
        assert!(rec.perception.nearest_def_dist_m.is_finite());
        assert!(rec.perception.handler_speed_m_s.is_finite());
        assert!(rec.perception.handler_yaw_rad.is_finite());
        assert!(rec.opportunity.legal_count > 0);
        assert!(!rec.opportunity.top_candidates.is_empty());
        assert!(rec.decision.chosen_action.is_some());
        assert!(!rec.intent.active_play_id.is_empty());
        if rec.execution.veto_reason.is_some() {
            assert!(
                rec.execution.applied_action.is_none(),
                "vetoed/interrupted execution must report applied_action=None: {rec:?}"
            );
        } else {
            assert_eq!(
                rec.execution.applied_action, rec.decision.chosen_action,
                "unvetoed evaluated decision must apply the chosen action"
            );
        }
        // On actions that mutate velocity/facing during execution (Drive/Pivot/Pass/Cut/Relocate),
        // Stage 1 perception must reflect pre-execution kinematics rather than post-execution state.
        if let Some(&(post_spd, post_yaw)) =
            post_step_kinematics.get(&(rec.tick, rec.player_roster_idx))
        {
            let is_kinematics_mutating = rec.execution.applied_action.as_deref().is_some_and(|a| {
                matches!(a, "drive" | "pass" | "cut" | "relocate" | "post_up")
                    || a.starts_with("Drive")
                    || a.starts_with("Pivot")
                    || a.starts_with("Pass")
            });
            if is_kinematics_mutating
                && ((rec.perception.handler_speed_m_s - post_spd).abs() > 1e-4
                    || (rec.perception.handler_yaw_rad - post_yaw).abs() > 1e-4)
            {
                observed_pre_exec_kinematics_distinct_from_post = true;
            }
        }
    }
    assert!(
        observed_pre_exec_kinematics_distinct_from_post,
        "expected Stage 1 perception on kinematics-mutating ticks to preserve pre-execution kinematics distinct from post-execution state"
    );
}

#[test]
fn decision_diagnostic_probe_supports_all_ten_slots_cooldown_wave_fields_and_max_records() {
    let mut spec = common::make_init_spec_with_ruleset(
        107,
        RuleSet::nba_default(),
        "boston_five_out",
        "mile_high_hub",
        12,
    );
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    spec.shot_kinematics = Some(ShotKinematicsConfigV1::default());

    let run_ticks = 300usize;

    // 1. Baseline without probe.
    let mut sink_off = VecSimSink::default();
    let mut eng_off = SimulationEngine::new(&spec, &mut sink_off).expect("init engine off");
    let mut cmds_off = Vec::new();
    for _ in 0..run_ticks {
        let st = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    // 2. Full 10-slot probe with generous cap.
    let mut sink_all = VecSimSink::default();
    let mut eng_all = SimulationEngine::new(&spec, &mut sink_all).expect("init engine all");
    eng_all.enable_decision_diagnostic_filtered(
        DecisionDiagnosticConfig {
            from_tick: 1,
            to_tick: run_ticks as u32,
            player_roster_idx: None,
            max_candidates: 5,
        },
        None,
        10_000,
    );
    let mut cmds_all = Vec::new();
    for _ in 0..run_ticks {
        let st = step_with_batch_ai(&mut eng_all, &mut sink_all, &mut cmds_all);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(
        eng_off.last_hashes, eng_all.last_hashes,
        "10-slot diagnostic probe must preserve bit-for-bit state/event/rolling hashes"
    );

    let recs = eng_all.diagnostic_records();
    let mut seen_slots = [false; 10];
    let mut seen_on_ball = false;
    let mut seen_off_ball = false;
    let mut seen_defense = false;
    let mut seen_cooldown = false;
    let mut seen_shell_role = false;
    let mut seen_play_concept = false;
    let mut seen_real_advantage = false;
    let mut seen_veto_or_applied = false;

    for rec in recs {
        assert!(rec.player_slot < 10);
        seen_slots[usize::from(rec.player_slot)] = true;
        match rec.role.as_str() {
            "on_ball" => seen_on_ball = true,
            "off_ball" => seen_off_ball = true,
            "defense" => {
                seen_defense = true;
                if let Some(sr) = rec.perception.shell_role.as_deref() {
                    if matches!(
                        sr,
                        "OnBall" | "StrongSideDeny" | "NailHelper" | "LowMan" | "WeakSidePerimeter"
                    ) {
                        seen_shell_role = true;
                    }
                }
            }
            other => panic!("unexpected role: {other}"),
        }
        if matches!(
            rec.perception.play_concept.as_str(),
            "FiveOutMotion"
                | "HighPnrSpread"
                | "HornsAction"
                | "FourOutOneIn"
                | "SplitAction"
                | "PostIso"
        ) {
            seen_play_concept = true;
        }
        if rec.perception.on_ball_advantage > 0.0
            || rec.perception.rim_protection_index > 0.0
            || rec.perception.clock_urgency > 0.0
        {
            seen_real_advantage = true;
        }
        assert!(rec.perception.defender_hip_lag_rad.is_finite());
        assert!(rec.perception.openness_m.is_finite());
        if rec.decision.window_state == "cooldown" {
            seen_cooldown = true;
            assert!(
                !rec.decision.active_intent.is_empty(),
                "cooldown record must preserve active_intent"
            );
            assert!(
                rec.decision.cooldown_remaining_ticks > 0,
                "cooldown record must report remaining cooldown ticks"
            );
        }
        if rec.execution.veto_reason.is_some() {
            assert!(rec.execution.applied_action.is_none());
            seen_veto_or_applied = true;
        } else if rec.execution.applied_action.is_some() {
            seen_veto_or_applied = true;
        }
    }

    assert!(
        seen_slots.iter().all(|&s| s),
        "expected all 10 court slots to be captured: {seen_slots:?}"
    );
    assert!(seen_on_ball, "expected on_ball records");
    assert!(seen_off_ball, "expected off_ball records");
    assert!(seen_defense, "expected defense records");
    assert!(seen_cooldown, "expected cooldown window records");
    assert!(
        seen_shell_role,
        "expected real Wave B ShellRole on defenders"
    );
    assert!(seen_play_concept, "expected real Wave C PlayConcept");
    assert!(seen_real_advantage, "expected real AdvantageState metrics");
    assert!(seen_veto_or_applied, "expected Stage 5 execution backfill");

    // 3. Single-slot filter + strict max_records cap.
    let mut sink_cap = VecSimSink::default();
    let mut eng_cap = SimulationEngine::new(&spec, &mut sink_cap).expect("init engine cap");
    eng_cap.enable_decision_diagnostic_filtered(
        DecisionDiagnosticConfig {
            from_tick: 1,
            to_tick: run_ticks as u32,
            player_roster_idx: None,
            max_candidates: 4,
        },
        Some(7),
        25,
    );
    let mut cmds_cap = Vec::new();
    for _ in 0..run_ticks {
        let st = step_with_batch_ai(&mut eng_cap, &mut sink_cap, &mut cmds_cap);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(eng_off.last_hashes, eng_cap.last_hashes);
    assert_eq!(eng_cap.diagnostic_records().len(), 25);
    assert!(
        eng_cap.diagnostic_truncated(),
        "exceeding max_records must set diagnostic_truncated() to true"
    );
    assert!(
        !eng_all.diagnostic_truncated(),
        "uncapped probe run must not report diagnostic_truncated()"
    );
    assert!(
        eng_cap
            .diagnostic_records()
            .iter()
            .all(|r| r.player_slot == 7),
        "slot_filter=Some(7) must only capture slot 7"
    );
}
