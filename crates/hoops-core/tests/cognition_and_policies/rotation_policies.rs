use crate::common;
use common::{make_init_spec, make_init_spec_with_ruleset};
use hoops_core::execution_hooks::{
    DecisionError, DecisionPoint, FreeThrowShooter, IntentionalFoulMode, Jumper, MatchPolicies,
    PlanRotation, PolicyRegistry, ReplaceDisqualified, RotationPlan, SetPieceSelectionReason,
    Substitution, TeamSide,
};
use hoops_core::*;

#[test]
fn voluntary_rotation_rejects_whole_plan_if_a_pair_is_invalid() {
    let spec = make_init_spec(10);
    for invalid in [false, true] {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<PlanRotation, _>("swap", move |request, _| {
                assert_eq!(request.observation.team.side, TeamSide::Home);
                let mut plan: RotationPlan = [None; rotation::MAX_PLANNED_SUBSTITUTIONS];
                plan[0] = Some(Substitution {
                    out: 0,
                    incoming: 5,
                    priority_tier: 5,
                });
                if invalid {
                    plan[1] = Some(Substitution {
                        out: 1,
                        incoming: 20,
                        priority_tier: 5,
                    });
                }
                Ok(Some(plan))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, PlanRotation::ID, "swap")
            .unwrap();
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        engine.state.game_phase = GamePhase::PeriodBreak;
        engine.state.q1_game_clock_ever_started = true;
        engine.step(&mut sink);
        assert_eq!(
            engine.state.team_states[0].active_lineup_slots[0],
            if invalid { 0 } else { 5 }
        );
        assert_eq!(
            engine.first_policy_rejection().map(|x| x.error),
            invalid.then_some(DecisionError::RejectedByEngine)
        );
    }
}

#[test]
fn disqualified_replacement_cannot_be_cancelled_or_bypass_fiba_eligibility() {
    let spec = make_init_spec_with_ruleset(10, RuleSet::fiba_default(), "home", "away", 12);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<ReplaceDisqualified, _>("locked", |request, _| {
            assert_eq!(request.observation.out, 0);
            assert!(!request.candidates.iter().any(|sub| sub.incoming == 5));
            Ok(Some(Substitution {
                out: 0,
                incoming: 5,
                priority_tier: 0,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, ReplaceDisqualified::ID, "locked")
        .unwrap();
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.players[0].foul_out_seq = Some(1);
    engine.state.players[5].fiba_sub_reentry_lock = FibaSubReentryLock::SubbedOutCannotReenter;
    engine.step(&mut sink);
    assert_eq!(engine.state.team_states[0].active_lineup_slots[0], 6);
    assert_eq!(
        engine.first_policy_rejection().unwrap().point,
        ReplaceDisqualified::ID
    );
}

fn commit_ruling(engine: &mut SimulationEngine, call: RuleCallSnapshot) {
    let ruling_id = engine.state.next_ruling_id;
    let tick = engine.state.sim_tick;
    engine.state.next_ruling_id += 1;
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::ClosedCommitted,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: call,
        ground_truth: call,
        eligible_sides: EligibleSidesMask(0),
        period_expired_after_ruling: false,
    });
    engine.step(&mut NullSimSink);
}

#[test]
fn special_selection_uses_only_live_eligible_players_and_keeps_designated_shooter() {
    let spec = make_init_spec(10);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<Jumper, _>("tip", |request, _| {
            assert_eq!(
                request.observation.reason,
                SetPieceSelectionReason::OpeningTip
            );
            Ok(Some(request.candidates[1]))
        })
        .unwrap();
    registry
        .register::<FreeThrowShooter, _>("technical", |request, _| {
            assert_eq!(
                request.observation.reason,
                SetPieceSelectionReason::TechnicalFreeThrow
            );
            Ok(Some(request.candidates[2]))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies.bind(TeamSide::Home, Jumper::ID, "tip").unwrap();
    policies
        .bind(TeamSide::Home, FreeThrowShooter::ID, "technical")
        .unwrap();
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies).unwrap();
    assert_eq!(engine.state.jump_ball_context.unwrap().jumpers, [1, 19]);
    commit_ruling(
        &mut engine,
        RuleCallSnapshot {
            rule_code: RuleCode::FOUL_TECH_CONDUCT,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            ft_count: 1,
            ..RuleCallSnapshot::default()
        },
    );
    assert_eq!(
        engine
            .state
            .ft_series_queue
            .top_mut()
            .unwrap()
            .shooter_roster_idx,
        2
    );
    engine.state.ft_series_queue.clear();
    commit_ruling(
        &mut engine,
        RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            victim_roster_idx: Some(3),
            ft_count: 2,
            ..RuleCallSnapshot::default()
        },
    );
    assert_eq!(
        engine
            .state
            .ft_series_queue
            .top_mut()
            .unwrap()
            .shooter_roster_idx,
        3
    );
    assert_eq!(engine.first_policy_rejection(), None);
}

#[test]
fn intentional_foul_auto_can_change_but_explicit_settings_win() {
    for mode in [
        IntentionalFoulPolicy::Auto,
        IntentionalFoulPolicy::Disabled,
        IntentionalFoulPolicy::ForceEnabled,
    ] {
        let mut spec = make_init_spec(10);
        spec.intentional_foul_policy = mode;
        let mut registry = PolicyRegistry::default();
        registry
            .register::<IntentionalFoulMode, _>("enabled", move |_, _| {
                assert_eq!(mode, IntentionalFoulPolicy::Auto);
                Ok(Some(true))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, IntentionalFoulMode::ID, "enabled")
            .unwrap();
        let mut engine =
            SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies).unwrap();
        engine.step(&mut NullSimSink);
        assert_eq!(
            engine.state.team_states[0].intentional_foul_mode,
            mode != IntentionalFoulPolicy::Disabled
        );
        assert_eq!(
            engine.state.team_states[1].intentional_foul_mode,
            mode == IntentionalFoulPolicy::ForceEnabled
        );
    }
}
