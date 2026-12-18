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
