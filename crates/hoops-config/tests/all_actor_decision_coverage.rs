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
        for _ in 0..5500 {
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

    eprintln!(
        "Live 5500-tick decision counts: {:?}, score={:?}, tape_len={}",
        counts1, score1, tape1
    );

    // Every primary actor layer MUST genuinely fire during a real match (no island modules)
    for required in DecisionKind::ALL {
        let n = counts1.get(&required).copied().unwrap_or(0);
        assert!(
            n >= 1,
            "DecisionKind::{:?} never fired during a real 5500-tick match! counts={:?}",
            required,
            counts1
        );
    }

    // Off-ball (4 attackers) and Defense (5 defenders) must fire at genuinely high frequency (>100 each)
    assert!(
        counts1
            .get(&DecisionKind::OffBallDecision)
            .copied()
            .unwrap_or(0)
            > 100,
        "OffBallDecision frequency too low: {:?}",
        counts1
    );
    assert!(
        counts1
            .get(&DecisionKind::DefensiveDecision)
            .copied()
            .unwrap_or(0)
            > 100,
        "DefensiveDecision frequency too low: {:?}",
        counts1
    );

    // Bit-for-bit determinism across runs
    assert_eq!(counts1, counts2, "non-deterministic decision counts");
    assert_eq!(score1, score2, "non-deterministic score");
    assert_eq!(tape1, tape2, "non-deterministic tape length");
}

struct ChallengeAndActorTracker {
    challenge_requests: Mutex<usize>,
    challenge_reviews: Mutex<usize>,
    onball_actors: Mutex<Vec<Option<u8>>>,
}

impl ChallengeAndActorTracker {
    fn new() -> Self {
        Self {
            challenge_requests: Mutex::new(0),
            challenge_reviews: Mutex::new(0),
            onball_actors: Mutex::new(Vec::new()),
        }
    }
}

impl DecisionProvider for ChallengeAndActorTracker {
    fn id(&self) -> &str {
        "challenge_and_actor_tracker"
    }

    fn decide(
        &self,
        input: &DecisionInput,
        _rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError> {
        if input.kind == DecisionKind::OnBallDecision {
            self.onball_actors
                .lock()
                .unwrap()
                .push(input.observation.actor_roster_idx);
        }
        if input.kind == DecisionKind::GameManagement
            && input
                .observation
                .context
                .get("situation")
                .is_some_and(|s| s == "coach_challenge_window")
            && input.legal_actions.iter().any(|a| a.id == "challenge_call")
        {
            *self.challenge_requests.lock().unwrap() += 1;
            return Ok(DecisionOutput {
                action_id: "challenge_call".to_string(),
                confidence: Some(0.99),
                probabilities: None,
                rationale: Some("test force coach challenge".to_string()),
                source: DecisionSource::Code {
                    provider_id: self.id().to_string(),
                },
            });
        }
        if input.kind == DecisionKind::RefereeCall
            && input
                .observation
                .context
                .get("gray_zone_kind")
                .is_some_and(|s| s == "challenge_review")
        {
            *self.challenge_reviews.lock().unwrap() += 1;
        }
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
fn coach_challenge_and_single_player_provider_isolation_e2e() {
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

    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("new engine");
    let tracker = Arc::new(ChallengeAndActorTracker::new());
    let mut router = DecisionRouter::default();
    router.set_scoped_provider(
        TeamSide::Home,
        DecisionKind::GameManagement,
        tracker.clone(),
    );
    router.set_scoped_provider(
        TeamSide::Away,
        DecisionKind::GameManagement,
        tracker.clone(),
    );
    router.set_referee_provider(tracker.clone());
    // Bind OnBallDecision strictly to Home roster_idx 0 only!
    router.set_player_provider(
        TeamSide::Home,
        0,
        DecisionKind::OnBallDecision,
        tracker.clone(),
    );
    engine.set_decision_router(router);

    let mut cmds = Vec::new();
    for _ in 0..4000 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
    }

    let ch_req = *tracker.challenge_requests.lock().unwrap();
    let ch_rev = *tracker.challenge_reviews.lock().unwrap();
    let onball_actors = tracker.onball_actors.lock().unwrap().clone();
    eprintln!(
        "Challenge & Actor Isolation E2E: challenge_requests={}, challenge_reviews={}, player0_onball_calls={}",
        ch_req,
        ch_rev,
        onball_actors.len()
    );

    assert!(
        ch_req >= 1,
        "Expected at least 1 GameManagement coach challenge request in 4000 ticks"
    );
    assert!(
        ch_rev >= 1,
        "Expected at least 1 RefereeCall ChallengeReview adjudication after coach challenge"
    );
    assert!(
        !onball_actors.is_empty(),
        "Expected roster_idx 0 to invoke custom OnBallDecision provider"
    );
    assert!(
        onball_actors.iter().all(|a| *a == Some(0)),
        "Single-player OnBallDecision provider leaked to another player: {:?}",
        onball_actors
    );
}
