use crate::common;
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

    // Emergence v2 routes all L3 player decisions (on-ball, off-ball, defensive),
    // L4 defense scheme updates, and inbound release decisions through DecisionRouter.
    let seen = counts.lock().unwrap();
    let on_ball = seen.get("OnBallDecision").copied().unwrap_or(0);
    let off_ball = seen.get("OffBallDecision").copied().unwrap_or(0);
    let defensive = seen.get("DefensiveDecision").copied().unwrap_or(0);
    let defense_scheme = seen.get("DefenseScheme").copied().unwrap_or(0);
    let inbound = seen.get("inbound_release").copied().unwrap_or(0);

    assert!(on_ball > 0, "expected OnBallDecision; seen={seen:?}");
    assert!(off_ball > 0, "expected OffBallDecision; seen={seen:?}");
    assert!(defensive > 0, "expected DefensiveDecision; seen={seen:?}");
    assert!(defense_scheme > 0, "expected DefenseScheme; seen={seen:?}");
    assert!(inbound > 0, "expected inbound_release; seen={seen:?}");

    // Verify cadence/event gating prevents per-tick call explosion on macro/restart decisions.
    assert!(
        defense_scheme < 200,
        "DefenseScheme should be possession/cadence gated (got {defense_scheme}); seen={seen:?}"
    );
    assert!(
        inbound < 200,
        "inbound_release should be restart-event gated (got {inbound}); seen={seen:?}"
    );
}
