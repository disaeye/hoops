use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hoops_config::*;
use hoops_core::decision::TeamSide;
use hoops_core::*;

struct CountingProvider {
    counts: Mutex<BTreeMap<DecisionKind, usize>>,
}

impl CountingProvider {
    fn new() -> Self {
        Self {
            counts: Mutex::new(BTreeMap::new()),
        }
    }

    fn snapshot(&self) -> BTreeMap<DecisionKind, usize> {
        self.counts.lock().unwrap().clone()
    }
}

impl DecisionProvider for CountingProvider {
    fn id(&self) -> &str {
        "counting_e2e_provider"
    }

    fn decide(
        &self,
        input: &DecisionInput,
        _rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError> {
        *self.counts.lock().unwrap().entry(input.kind).or_insert(0) += 1;
        let chosen = input
            .legal_actions
            .iter()
            .max_by(|a, b| {
                a.code_score
                    .unwrap_or(0.0)
                    .total_cmp(&b.code_score.unwrap_or(0.0))
            })
            .or_else(|| input.legal_actions.first())
            .ok_or(DecisionProviderError::EmptyCandidates)?;
        Ok(DecisionOutput {
            action_id: chosen.id.clone(),
            confidence: Some(0.95),
            probabilities: None,
            rationale: None,
            source: DecisionSource::Code {
                provider_id: self.id().to_string(),
            },
        })
    }
}

#[test]
fn live_match_triggers_all_actor_layers_deterministically() {
    let cfg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap();
    let bundle = ConfigBundle::load_from_dir(&cfg_dir).expect("load config bundle");
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            777_123,
            StateHashMode::Disabled,
        )
        .expect("build match spec");

    let run_once = || {
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("new engine");
        let tracker = Arc::new(CountingProvider::new());
        let mut router = DecisionRouter::default();
        router.set_side_provider(TeamSide::Home, tracker.clone());
        router.set_side_provider(TeamSide::Away, tracker.clone());
        router.set_referee_provider(tracker.clone());
        engine.set_decision_router(router);

        let mut cmds = Vec::new();
        for _ in 0..4000 {
            let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        }

        let counts = tracker.snapshot();
        let score = (
            engine.state.team_states[0].score_on_court,
            engine.state.team_states[1].score_on_court,
        );
        let tape_len = engine.decision_tape().len();
        // Verify every on-court player's last_cadence_ticks stayed strictly inside [t_min, t_max]
        for p in &engine.state.players {
            if p.is_present {
                let b = p.decision_clock.bounds;
                let c = p.decision_clock.last_cadence_ticks;
                assert!(
                    c >= b.t_min_ticks && c <= b.t_max_ticks,
                    "cadence {} out of personal bounds [{}, {}]",
                    c,
                    b.t_min_ticks,
                    b.t_max_ticks
                );
            }
        }
        (counts, score, tape_len)
    };

    let (counts1, score1, tape1) = run_once();
    let (counts2, score2, tape2) = run_once();

    eprintln!("Live 4000-tick decision counts: {:?}, score={:?}, tape_len={}", counts1, score1, tape1);

    // Every primary actor layer MUST genuinely fire during a real match (no island modules)
    for required in [
        DecisionKind::PlayCall,
        DecisionKind::Substitution,
        DecisionKind::OnBallDecision,
        DecisionKind::OffBallDecision,
        DecisionKind::DefensiveDecision,
        DecisionKind::RefereeCall,
    ] {
        let n = counts1.get(&required).copied().unwrap_or(0);
        assert!(
            n >= 1,
            "DecisionKind::{:?} never fired during a real 4000-tick match! counts={:?}",
            required,
            counts1
        );
    }

    // Off-ball (4 attackers) and Defense (5 defenders) must fire at genuinely high frequency (>100 each)
    assert!(
        counts1.get(&DecisionKind::OffBallDecision).copied().unwrap_or(0) > 100,
        "OffBallDecision frequency too low: {:?}",
        counts1
    );
    assert!(
        counts1.get(&DecisionKind::DefensiveDecision).copied().unwrap_or(0) > 100,
        "DefensiveDecision frequency too low: {:?}",
        counts1
    );

    // Bit-for-bit determinism across runs
    assert_eq!(counts1, counts2, "non-deterministic decision counts");
    assert_eq!(score1, score2, "non-deterministic score");
    assert_eq!(tape1, tape2, "non-deterministic tape length");
}
