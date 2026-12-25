//! Local fixtures for the authoritative basket direction. No hook in production builds.
use crate::engine::*;
use crate::model::VecSimSink;
use crate::slice::ReplayBoundary;

use crate::test_common as common;

fn spec(ruleset: RuleSet) -> MatchInitSpecV2 {
    let mut spec = common::make_init_spec_with_ruleset(42, ruleset, "h", "a", 12);
    // Short regulation periods reach halftime in a few hundred ticks.
    spec.ruleset.clocks.quarter_sec = 3;
    spec
}

fn drive_to_inbound(engine: &mut SimulationEngine, sink: &mut VecSimSink, quarter: u8) {
    let mut anchor = ReplayBoundary::opening(&engine.state).unwrap();
    for _ in 0..40_000 {
        let status = loop {
            let status = step_with_batch_ai(engine, sink, &mut Vec::new());
            if let StepStatus::AwaitingPostWhistle { .. } = status {
                continue;
            }
            break status;
        };
        let (next, _) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
        anchor = next;
        if engine.state.quarter == quarter && engine.state.game_phase == GamePhase::InboundSetup {
            return;
        }
        if matches!(engine.state.cursor, EngineCursor::GameFinished) {
            break;
        }
    }
    panic!("never reached the Q{quarter} throw-in");
}

/// Where the period-opening throw-in is taken, and whether that is the inbounding
/// team's own backcourt, which is the first committed direction fact of a period.
fn period_opening_side(engine: &SimulationEngine) -> (CommandSide, f64) {
    let inbound = engine.state.inbound_context.as_ref().unwrap();
    let team_idx = inbound.side.team_index().unwrap();
    let inbounding_dir = crate::rules::attack_direction(engine.state.quarter, team_idx);
    (inbound.side, inbounding_dir)
}

fn assert_period_direction(ruleset: RuleSet, quarter: u8) {
    let spec = spec(ruleset.clone());
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    drive_to_inbound(&mut engine, &mut sink, quarter);
    let (side, dir) = period_opening_side(&engine);
    let team_idx = side.team_index().unwrap();
    // First half: Home attacks +x; second half and every overtime: Home attacks -x.
    let expected_home_dir = if quarter <= 2 { 1.0 } else { -1.0 };
    assert_eq!(
        crate::rules::attack_direction(quarter, 0),
        expected_home_dir,
        "Q{quarter}: Home's basket"
    );
    assert_eq!(
        dir,
        if team_idx == 0 {
            expected_home_dir
        } else {
            -expected_home_dir
        }
    );

    // The period-opening inbound is administered from the inbounding team's own
    // backcourt endline, i.e. behind the basket it defends, not the one it attacks.
    // Committed facts: the released pass start, the catching team and the
    // frontcourt classification at the catch.
    let mut formation = VecSimSink::default();
    let mut thrower_slot = None;
    let mut pass_start = None;
    let mut caught = false;
    for _ in 0..128 {
        loop {
            let status = step_with_batch_ai(&mut engine, &mut formation, &mut Vec::new());
            if let StepStatus::AwaitingPostWhistle { .. } = status {
                continue;
            }
            break;
        }
        if thrower_slot.is_none()
            && engine.state.inbound_sub_stage == 1
            && engine
                .state
                .inbound_context
                .as_ref()
                .is_some_and(|inb| inb.inbound_ball_at_disposal)
        {
            thrower_slot = engine.state.ball.owner_slot;
        }
        if pass_start.is_none()
            && engine.state.game_phase == GamePhase::InboundSetup
            && engine.state.ball.ball_state == BallState::PassFlight
        {
            pass_start = Some(engine.state.inbound_pass_start_m);
        }
        if engine.state.game_phase == GamePhase::LiveBall {
            caught = true;
            break;
        }
    }
    assert!(caught, "Q{quarter}: the opening throw-in completed");
    let thrower_slot = thrower_slot.expect("thrower holds the ball");
    let thrower_team = usize::from(thrower_slot) / 5;
    assert_eq!(thrower_team, team_idx, "the inbounding team throws in");
    let inb_at_release = pass_start.expect("the throw-in pass was released");
    let nba = ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::NbaRule7;
    if nba {
        // NBA: the period opens from the inbounding team's own baseline, behind
        // the basket it defends.
        let defended_dir = -dir;
        assert!(
            inb_at_release[0] * defended_dir > engine.geom.half_length_m,
            "Q{quarter}: the throw-in starts behind the {defended_dir:+.0} endline (x={:.2})",
            inb_at_release[0]
        );
    } else {
        // FIBA Art. 9: the period opens with an alternating throw-in at the
        // centre line extended, opposite the scorer's table; never deep in the
        // inbounding team's attacking half.
        assert!(
            inb_at_release[0] * dir < 1.0,
            "Q{quarter}: the centre-line throw-in is not deep in the attacking half (x={:.2})",
            inb_at_release[0]
        );
    }
    let catcher = engine.state.ball.owner_slot.expect("receiver took control");
    assert_eq!(usize::from(catcher) / 5, team_idx);
    if nba {
        assert!(
            !engine.state.ball_in_frontcourt,
            "Q{quarter}: the baseline catch is in the inbounding team's backcourt"
        );
    }
    // The attacked rim lies ahead along the attack direction and in that frontcourt.
    let (rim_x, _) = engine.geom.rim_xy(dir);
    assert!(rim_x * dir > 0.0);
    assert!(engine.geom.ball_has_entered_frontcourt(rim_x, dir));
    assert!(!engine.geom.ball_has_entered_frontcourt(-rim_x, dir));
}

#[test]
fn first_half_keeps_the_opening_baskets() {
    // NBA opens with a tip and FIBA with an arrow throw-in only for Q1; Q2 is a
    // throw-in in both, so the committed first-half fact is observed there.
    assert_period_direction(RuleSet::nba_default(), 2);
    assert_period_direction(RuleSet::fiba_default(), 2);
}

#[test]
fn second_half_attacks_the_other_basket() {
    assert_period_direction(RuleSet::nba_default(), 3);
    assert_period_direction(RuleSet::fiba_default(), 3);
}

#[test]
fn overtime_keeps_the_second_half_baskets() {
    // A tied regulation is not guaranteed with short quarters, so hold the score
    // level through Q4; only the direction facts are under test.
    let spec = spec(RuleSet::nba_default());
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    drive_to_inbound(&mut engine, &mut sink, 3);
    assert_period_in_q(&engine);
    let mut reached = false;
    for _ in 0..4_000 {
        let status = loop {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
            if let StepStatus::AwaitingPostWhistle { .. } = status {
                continue;
            }
            break status;
        };
        if engine.state.quarter >= 4 && engine.state.quarter < 5 {
            let level = engine.state.team_states[0]
                .score_on_court
                .max(engine.state.team_states[1].score_on_court);
            engine.state.team_states[0].score_on_court = level;
            engine.state.team_states[1].score_on_court = level;
        }
        if engine.state.quarter == 5 && engine.state.game_phase == GamePhase::JumpBall {
            reached = true;
            break;
        }
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }
    assert!(
        reached,
        "overtime opened with a centre jump; ended at Q{}",
        engine.state.quarter
    );
    assert_eq!(
        crate::rules::attack_direction(5, 0),
        -1.0,
        "overtime extends the second half"
    );
    // Play on until one team controls the ball, then read the committed direction
    // from the control region and the rim that team attacks.
    let mut controlled = None;
    for _ in 0..200 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        if engine.state.game_phase == GamePhase::LiveBall
            && matches!(
                engine.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
        {
            if let Some(owner) = engine.state.ball.owner_slot {
                controlled = Some(owner);
                break;
            }
        }
    }
    let owner = controlled.expect("an overtime team took control");
    let team_idx = usize::from(owner) / 5;
    let dir = crate::rules::attack_direction(5, team_idx);
    let (rim_x, _) = engine.geom.rim_xy(dir);
    assert!(
        engine.geom.ball_has_entered_frontcourt(rim_x, dir),
        "Q5: the attacked rim is in that team's frontcourt"
    );
    let in_frontcourt = engine.player_control_is_in_frontcourt(
        team_idx,
        engine.state.team_states[team_idx].active_lineup_slots[usize::from(owner) % 5],
        engine.state.ball.position_m[0],
    );
    // Consistency: the kernel's frontcourt test and the authority agree on the
    // half-court sign regardless of where on court the control happened to be.
    let owner_x = engine.state.players[usize::from(
        engine.state.team_states[team_idx].active_lineup_slots[usize::from(owner) % 5],
    )]
    .x_m;
    assert_eq!(
        in_frontcourt,
        owner_x * dir > 0.0,
        "Q5: frontcourt classification follows the second-half basket"
    );
}

fn assert_period_in_q(engine: &SimulationEngine) {
    let dir = crate::rules::attack_direction(engine.state.quarter, 0);
    assert_eq!(
        dir, -1.0,
        "Q{}: Home attacks -x in the second half",
        engine.state.quarter
    );
}
