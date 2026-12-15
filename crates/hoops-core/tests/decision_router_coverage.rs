mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hoops_core::*;

struct RecordingProvider {
    sub_decisions: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl DecisionProvider for RecordingProvider {
    fn id(&self) -> &str {
        "recording_test_provider"
    }

    fn decide(
        &self,
        input: &DecisionInput,
        _rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError> {
        let key = input
            .observation
            .context
            .get("sub_decision")
            .cloned()
            .unwrap_or_else(|| format!("{:?}", input.kind));
        *self.sub_decisions.lock().unwrap().entry(key).or_insert(0) += 1;

        let chosen = input
            .legal_actions
            .iter()
            .max_by(|a, b| {
                a.code_score
                    .unwrap_or(0.0)
                    .total_cmp(&b.code_score.unwrap_or(0.0))
            })
            .ok_or(DecisionProviderError::EmptyCandidates)?;
        Ok(DecisionOutput {
            action_id: chosen.id.clone(),
            confidence: Some(0.9),
            probabilities: None,
            rationale: Some("test_override".to_string()),
            source: DecisionSource::Model {
                profile_id: self.id().to_string(),
                protocol: "test".to_string(),
                model_id: "test-v1".to_string(),
                latency_ms: 0,
                input_tokens: None,
                output_tokens: None,
            },
        })
    }
}

#[test]
fn decision_router_invokes_tactical_and_game_theory_sub_decisions() {
    let spec = common::make_init_spec(42);
    let mut sink = NullSimSink;
    let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    let counts: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let provider: Arc<dyn DecisionProvider> = Arc::new(RecordingProvider {
        sub_decisions: Arc::clone(&counts),
    });

    let mut router = DecisionRouter::default();
    for side in [TeamSide::Home, TeamSide::Away] {
        for kind in [
            DecisionKind::OnBallDecision,
            DecisionKind::OffBallDecision,
            DecisionKind::DefensiveDecision,
            DecisionKind::DefenseScheme,
        ] {
            router.set_scoped_provider(side, kind, Arc::clone(&provider));
        }
    }
    eng.set_decision_router(router);

    let mut cmds = Vec::new();
    for _ in 0..3_000 {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    let seen = counts.lock().unwrap();
    let pass_style = seen.get("pass_style").copied().unwrap_or(0);
    let jump_lane = seen.get("jump_passing_lane").copied().unwrap_or(0);
    let low_man = seen.get("low_man_assignment").copied().unwrap_or(0);
    let xout = seen.get("xout_rotation").copied().unwrap_or(0);
    let crash = seen.get("crash_offensive_glass").copied().unwrap_or(0);
    let inbound = seen.get("inbound_release").copied().unwrap_or(0);

    assert!(pass_style > 0, "expected pass_style; seen={seen:?}");
    assert!(jump_lane > 0, "expected jump_passing_lane; seen={seen:?}");
    assert!(low_man > 0, "expected low_man_assignment; seen={seen:?}");
    assert!(xout > 0, "expected xout_rotation; seen={seen:?}");
    assert!(crash > 0, "expected crash_offensive_glass; seen={seen:?}");
    assert!(inbound > 0, "expected inbound_release; seen={seen:?}");

    // Verify geometric pre-filtering and event gating prevent per-tick call explosion
    assert!(
        jump_lane < 400,
        "jump_passing_lane should be geometrically pre-filtered (got {jump_lane}); seen={seen:?}"
    );
    assert!(
        low_man < 500,
        "low_man_assignment should be event/cadence gated (got {low_man}); seen={seen:?}"
    );
}
