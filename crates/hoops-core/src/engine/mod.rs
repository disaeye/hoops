use crate::canonical_le_bytes::quantize_mm;
#[cfg(test)]
use crate::canonical_le_bytes::CanonicalLeBytes;
use crate::decision;
use crate::execution_hooks::{self, MatchPolicies, PolicyRejection};
use crate::intent_state::{EngineIntentState, SELF_COACH_NONE};
use crate::model::{
    AuditGroundTruthRecord, BoundedTickEventBuf, DebugOverlayFrameV1, PublicFrameV1, SimSink,
};
#[cfg(test)]
use crate::model::{EngineCheckpointSnapshotV2, NullSimSink, SUB_DS_UNITS};
use crate::physics::{CcdDebugHooks, ContactPairs, CourtGeometry};
use crate::rng::RngBudgetExceeded;
use crate::rules::advance_clocks_sub_ds;
#[cfg(test)]
use crate::rules::set_clocks_exact_ds;
use crate::tactics::observe_pnr_coverage;
use crate::{commands::*, config_ir::*, enums::*, events::*, state::*, tunables::*};
use thiserror::Error;
// --- 四层架构显式物理分目录（L4 -> L3 -> L2 -> L1） ---
mod l1_physics;
mod l2_rules;
mod l3_cognition;
mod l4_coach;
mod probes;

// 运行时基础设施（不归属单一决策层）
mod batch_driver;
mod checkpoint;
mod frames;
mod init;
pub(crate) mod slice_runner;
mod stage8;

// 公开与引擎内模块路径桥接
#[cfg(any(test, feature = "baseline-probe"))]
pub use probes::baseline_probe;
#[cfg(test)]
use probes::{clutch_probe, hold_probe, start_play_probe};

use l1_physics::kinematics::{CcdBuildContext, KinematicPlanContext, KinematicScreenContext};
use l1_physics::{physics, screens, shot_forms};
use l2_rules::{ingress, referee_decision};
use l3_cognition::policy_control;
pub use l3_cognition::{defense, offense, strict_policy};

pub use batch_driver::step_with_batch_ai;
pub use checkpoint::{SliceCheckpointError, SliceCheckpointV3};
pub use ingress::{AcceptedSliceInput, SliceIngress, SliceIngressError, SliceInput};
pub use offense::SwitchIsoState;
pub use policy_control::{PendingPolicySwitchSnapshot, PolicyControlSnapshot};
pub use probes::decision_diagnostic_probe::{
    DecisionDiagnosticConfig, DecisionDiagnosticProbe, DecisionDiagnosticRecord,
    DiagnosticCandidateScore, DiagnosticDecisionStage, DiagnosticExecutionStage,
    DiagnosticIntentStage, DiagnosticOpportunityStage, DiagnosticPerceptionStage,
};
pub use screens::ScreenObservation;

use defense::DefensePlaybooks;
pub(in crate::engine) use l2_rules::contact_rules::{
    advance_fiba_closely_guarded_timer, attacker_path_direct_to_rim, charge_contact_candidate,
    charge_contact_is_legal, defender_is_vertical_shot_contest, dribble_carry_violation,
    fiba_active_legal_guarding_position, fiba_closely_guarded, fiba_ncsc_suppresses_charge,
    is_legal_guarding_position, nba_restricted_area_forbids_charge,
    player_has_foot_in_restricted_area, rip_through_foul_window, shooting_motion_foul_probability,
    tracks_held_ball_footfalls, ChargeAttacker, ChargeDefender,
};
pub(in crate::engine) use l2_rules::rebound::{is_aerial_rebound_tap, live_ball_03s_allows_shot};
use l4_coach::play_orchestration::RoleBindingMemo;

pub const MAX_SIM_TICKS: u32 = 200_000;

const DRIBBLE_BOUNCE_PHASE_RAD_PER_TICK: f64 = 0.95;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EngineInitError {
    #[error("MatchInitSpecV2 size {bytes} exceeds 256 KiB ({limit})")]
    InitSpecTooLarge { bytes: usize, limit: usize },
    #[error("invalid team roster count for team {side}")]
    InvalidRosterCount { side: u8 },
    #[error("invalid court rules: {0}")]
    InvalidCourtRules(&'static str),
    #[error("physics parameter arrays outside safe ranges")]
    InvalidPhysicsTunables,
    #[error("invalid compiled playbook graph extension")]
    InvalidPlaybookGraphs,
    #[error("invalid shot kinematics config: {0}")]
    InvalidShotKinematics(#[from] ShotKinematicsConfigError),
    #[error("invalid checkpoint state")]
    InvalidCheckpoint,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ReplayCommandError {
    #[error("expected ingress_seq {expected}, got {got}")]
    IngressSeqMismatch { expected: u64, got: u64 },
    #[error("command quota exceeded")]
    QuotaExceeded,
    #[error("command rejected during replay: {0:?}")]
    Rejected(CommandRejectReason),
}

/// One off-ball screen: the screener slot, the cutter slot it screens for, and
/// the screener's public court position at the moment the screen was detected.
#[derive(Debug, Clone, Copy)]
pub struct OffBallScreen {
    pub screener_pos: usize,
    pub cutter_pos: usize,
    pub screener_xy: (f64, f64),
}

/// Maximum number of off-ball screens that can be active on the same tick.
/// Together with the single on-ball screen this caps concurrent screens at four.
pub(super) const MAX_CONCURRENT_OFFBALL_SCREENS: usize = 3;

/// Read-only snapshot of the live offense's public play state.
#[derive(Debug, Clone, Copy)]
pub struct OffenseInspection {
    /// Whether the active play owns a compiled V2 graph.
    pub has_graph: bool,
    /// The graph node the play currently occupies.
    pub node_id: u8,
    /// The on-ball screen: (screener position, handler position, screener xy).
    pub ball_screen: Option<(usize, usize, (f64, f64))>,
    /// The off-ball screens currently set.
    pub offball_screens: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    /// How many entries of `offball_screens` are populated.
    pub offball_screen_count: usize,
    /// The dynamic fast-break lane target of each lineup position.
    pub transition_lanes: [(f64, f64); 5],
}

/// Test hook that forces a referee-noise branch once, so the real path can be
/// exercised deterministically; it never alters the probability draws themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefereeOverride {
    InadvertentWhistle,
    Flopping,
    /// Skips only the probability of a real pre-release receiver bump; the
    /// contact and closing-speed conditions still have to hold.
    InboundBump,
    /// Force the call only after real contact by a moving screen setter.
    MovingScreen,
}

/// Probability per live ball tick of an inadvertent whistle (Rule 6 §V(a)(8)):
/// a rare official error, about 0.04 per NBA game.
pub const INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK: f64 = 2.0e-6;
/// Probability per uncalled contact tick that the contact is judged a flop
/// (Rule 10 §XVII / FIBA Art. 36.2.1): about 0.03 per game.
pub const FLOPPING_PROB_PER_UNCALLED_CONTACT: f64 = 3.0e-5;

// Preserve the established public path while state lives outside engine execution.
pub use crate::intent_state::HoldCommitment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldCommitmentStatus {
    None,
    Active,
    Reevaluate,
}

pub struct SimulationEngine {
    pub state: GameState,
    init_spec_sha256: [u8; 32],
    policies: MatchPolicies,
    first_policy_rejection: Option<PolicyRejection>,
    /// Single home for every engine-side commitment (`DEC-075`): restored
    /// engines continue from exactly these values.
    pub intent: EngineIntentState,
    pending_policy_switches: Vec<(u64, execution_hooks::SwitchPolicyBinding)>,
    next_policy_switch_sequence: u64,
    policy_binding_audit: Vec<execution_hooks::PolicyBindingApplied>,
    policy_control_boundary: bool,
    policy_last_control_side: Option<CommandSide>,
    // Roles already used for this throw-in, independent of subsequent policy bindings.
    // 12 immutable config fields (not hashed into StateHash):
    pub seed: u64,
    pub philox_key: [u32; 2],
    pub canonical_team_ids: [u8; 2],
    pub intentional_foul_policy: IntentionalFoulPolicy,
    pub state_hash_mode: StateHashMode,
    pub config_hashes: ConfigHashes,
    pub ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub playbooks: Vec<CompiledPlaybook>,
    pub playbook_graphs: Vec<CompiledPlaybookGraphV2>,
    pub defenses: DefensePlaybooks,
    pub defense_strategy: Option<CompiledDefenseStrategyV2>,
    pub shot_kinematics: Option<ShotKinematicsConfigV1>,
    pub badges: Vec<BadgeDef>,
    pub teams: [CompiledTeamSnapshot; 2],
    // Derived & transient per-tick buffers:
    pub geom: CourtGeometry,
    pub prev_rolling_hash: [u8; 32],
    pub current_tick_events: BoundedTickEventBuf<48>,
    pub last_hashes: ([u8; 32], [u8; 32], [u8; 32]),
    pub last_public_frame: PublicFrameV1,
    pub last_debug_frame: DebugOverlayFrameV1,
    pub pending_audit: AuditGroundTruthRecord,
    pub debug_ccd_hooks: CcdDebugHooks,
    pub debug_referee_override: Option<RefereeOverride>,
    transient_target_xy: [(f64, f64); 10],
    // Memo of the pure legacy AssignRoles binding (see `RoleBindingMemo`).
    role_binding_memo: RoleBindingMemo,
    transient_epv_centi: [i16; 10],
    transient_debug_flags: [u8; 10],
    /// 散球起源于传球时的接球目标（ISS-013）：同一回合内由目标球员救回时记为
    /// 险些失手的传球完成，而不是重发回合建立事件。非规范状态，不参与哈希。
    /// Pre-impulse closing speed of the latest cross-team contact per slot (m/s);
    /// transient per tick, never hashed or serialized.
    transient_contact_closing_m_s: [f64; 10],
    transient_def_rule_idx: u16,
    body_screen_contacts: [u8; 10],
    moving_screen_attempt: [bool; 10],
    screen_used_this_tick: bool,
    /// Transient audit latch: (possession_id, shooter_roster_idx) if the active windup
    /// shot began off a live ball screen (captured before windup revokes screen counters).
    pending_shot_off_screen: Option<(u32, u8)>,
    pub screen_observations: [Option<ScreenObservation>; 5],
    #[cfg(test)]
    pub(crate) defense_responsibility_probe:
        [Option<crate::engine::defense::DefenseResponsibilityProbe>; 2],
    /// Public-observation on-ball switch tracker per team (ARCH §5.2 `SwitchIso`).
    /// Own-side coach sidecars (ARCH §10.5); engine-local, never part of `GameState`.
    /// Last decision's possession, global ball slot and roster identity. Cleared
    /// at the first discontinuity rather than allowing a later return to revive it.
    persistent_hold_semantics: bool,
    /// A phase chosen before movement is committed after this tick's old-phase
    /// CCD/screen observations. It is empty at every checkpoint boundary.
    pending_play_phase: [Option<(u8, bool, u8)>; 2],
    decision_router: crate::decision::DecisionRouter,
    pub referee_profile: crate::decision::RefereeProfile,
    decision_tape: Vec<crate::decision::DecisionRecord>,
    diagnostic_probe: Option<DecisionDiagnosticProbe>,
    state_hash_scratch: Vec<u8>,
    event_wire_scratch: Vec<u8>,
}

impl SimulationEngine {
    /// Two defenders closer than this to the holder constitute a real double-team
    /// that ends a Hold commitment.
    const HOLD_TRAP_RADIUS_M: f64 = 1.6;
    /// An outlet is worth looking at only within comfortable passing range.
    const HOLD_OUTLET_RANGE_M: f64 = 9.0;
    /// A teammate with no defender closer than this is genuinely open.
    const HOLD_OUTLET_COVER_M: f64 = 2.4;

    /// Enable the optional read-only 5-stage decision diagnostic probe.
    /// Does not affect RNG, `GameState`, or `rolling_hash`.
    pub fn enable_decision_diagnostic(&mut self, config: DecisionDiagnosticConfig) {
        self.diagnostic_probe = Some(DecisionDiagnosticProbe::new(config));
    }

    /// Disable the read-only 5-stage decision diagnostic probe and clear buffered records.
    pub fn disable_decision_diagnostic(&mut self) {
        self.diagnostic_probe = None;
    }

    /// Borrow all diagnostic records captured so far.
    pub fn diagnostic_records(&self) -> &[DecisionDiagnosticRecord] {
        self.diagnostic_probe
            .as_ref()
            .map_or(&[], |probe| probe.records.as_slice())
    }

    /// Take all diagnostic records captured so far, leaving the probe enabled with an empty buffer.
    pub fn take_diagnostic_records(&mut self) -> Vec<DecisionDiagnosticRecord> {
        self.diagnostic_probe
            .as_mut()
            .map_or_else(Vec::new, |probe| core::mem::take(&mut probe.records))
    }

    #[inline]
    pub(in crate::engine) fn should_diagnose_player(&self, roster_idx: u8) -> bool {
        self.diagnostic_probe
            .as_ref()
            .is_some_and(|probe| probe.config.matches(self.state.sim_tick, roster_idx))
    }

    pub fn first_policy_rejection(&self) -> Option<PolicyRejection> {
        self.first_policy_rejection
    }

    pub(in crate::engine) fn policy_side(team_idx: usize) -> decision::TeamSide {
        if team_idx == 0 {
            decision::TeamSide::Home
        } else {
            decision::TeamSide::Away
        }
    }

    fn player_policy_slot(&self, roster: u8) -> Option<u8> {
        self.state
            .players
            .get(usize::from(roster))?
            .on_court_slot
            .map(|slot| slot % 5)
    }

    /// Whether an accepted `Hold` is still a live commitment for this holder.
    ///
    fn player_policy_observation(
        &self,
        team_idx: usize,
        roster: u8,
    ) -> execution_hooks::PlayerDecision {
        let player = &self.state.players[usize::from(roster)];
        execution_hooks::PlayerDecision {
            side: Self::policy_side(team_idx),
            roster,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            position_m: [player.x_m, player.y_m],
            facing_rad: player.facing_rad,
        }
    }

    /// The on-ball holder's observation. Visible facts only: its own footwork and
    /// control, its teammates' positions and how closely they are guarded, the two
    /// clocks, the score, the rule-authoritative attack direction and the action it
    /// is already executing. No opponent plan, tendency or assignment is copied in.
    fn on_ball_observation(
        &self,
        off_idx: usize,
        owner_r: u8,
        attack_dir: f64,
        def_idx: usize,
    ) -> execution_hooks::OnBallObservation {
        let player = &self.state.players[usize::from(owner_r)];
        let fw = &player.footwork;
        let order = self.state.team_states[off_idx].active_lineup_slots;
        let (ox, oy) = (player.x_m, player.y_m);
        let mut outlets = [None; 5];
        for (slot, &roster) in order.iter().enumerate() {
            if roster == ROSTER_IDX_NONE || roster == owner_r {
                continue;
            }
            let teammate = &self.state.players[usize::from(roster)];
            let nearest = self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(|&d| d != ROSTER_IDX_NONE)
                .map(|d| {
                    let defender = &self.state.players[usize::from(d)];
                    libm::hypot(defender.x_m - teammate.x_m, defender.y_m - teammate.y_m)
                })
                .fold(f64::INFINITY, f64::min);
            outlets[slot] = Some(execution_hooks::VisibleOutlet {
                slot: slot as u8,
                roster,
                position_m: [teammate.x_m, teammate.y_m],
                distance_m: libm::hypot(teammate.x_m - ox, teammate.y_m - oy),
                nearest_defender_m: nearest.is_finite().then_some(nearest),
            });
        }
        execution_hooks::OnBallObservation {
            player: self.player_policy_observation(off_idx, owner_r),
            quarter: self.state.quarter,
            score: [
                self.state.team_states[0].score_on_court,
                self.state.team_states[1].score_on_court,
            ],
            attack_direction: attack_dir,
            holder: execution_hooks::HolderState {
                dribble_status: fw.dribble_status,
                steps_since_gather: fw.steps_since_gather,
                pivot_lifted_for_shot_or_pass: fw.pivot_lifted_for_shot_or_pass,
                both_feet_locked: fw.pivot_foot == PivotFoot::LockedBothFeetAfterStep1JumpStop
                    || fw.landed_simultaneously_after_step1,
                feet_set_ticks: player.feet_set_ticks,
                airborne: player.z_m > 0.02,
                paint_timer_ds: player.paint_timer_ds.min(u16::from(u8::MAX)) as u8,
            },
            outlets,
            action_state: player.action_state,
            action_timer_ds: player.action_timer_ds.min(u16::from(u8::MAX)) as u8,
            has_active_play: self
                .playbooks
                .iter()
                .any(|pb| pb.play_id == self.state.active_play_id[off_idx]),
            play_phase_idx: self.state.play_phase_idx[off_idx],
        }
    }

    pub(super) fn team_policy_observation(&self, team_idx: usize) -> execution_hooks::TeamDecision {
        execution_hooks::TeamDecision {
            side: Self::policy_side(team_idx),
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            quarter: self.state.quarter,
            score: self
                .state
                .team_states
                .each_ref()
                .map(|team| team.score_on_court),
            lineup: self.state.team_states[team_idx]
                .active_lineup_slots
                .map(|r| (r != ROSTER_IDX_NONE).then_some(r % 15)),
        }
    }

    pub(super) fn accept_policy<P: execution_hooks::DecisionPoint>(
        &mut self,
        team_idx: usize,
        proposed: Result<Option<P::Output>, execution_hooks::DecisionError>,
    ) -> Option<P::Output> {
        Self::accept_policy_at::<P>(
            &mut self.first_policy_rejection,
            self.state.sim_tick,
            team_idx,
            proposed,
        )
    }

    fn accept_policy_at<P: execution_hooks::DecisionPoint>(
        rejection: &mut Option<PolicyRejection>,
        tick: u32,
        team_idx: usize,
        proposed: Result<Option<P::Output>, execution_hooks::DecisionError>,
    ) -> Option<P::Output> {
        match proposed {
            Ok(value) => value,
            Err(error) => {
                rejection.get_or_insert(PolicyRejection {
                    tick,
                    side: Self::policy_side(team_idx),
                    point: P::ID,
                    error,
                });
                None
            }
        }
    }

    /// Whether this live-ball tick counts as a dribble for `dribbles_since_catch`:
    /// only while the ball is actually being dribbled, not while it is held
    /// through the catch settle or the shot windup. Both the assist credit and
    /// the L2M "has the offense advanced the ball" check read that counter.
    pub(super) fn dribble_movement_counts(
        ball_state: BallState,
        speed_m_s: f64,
        action_state: PlayerActionState,
    ) -> bool {
        ball_state == BallState::Dribble
            && (speed_m_s > 0.7
                || matches!(
                    action_state,
                    PlayerActionState::Drive | PlayerActionState::PostBackdown
                ))
    }

    /// Deterministically step 1 tick across the 8-stage pipeline (§3.1 / §3.3).
    pub fn step(&mut self, sink: &mut impl SimSink) -> StepStatus {
        match self.state.cursor {
            EngineCursor::GameFinished => {
                if self.state.end_reason == Some(GameEndReason::DeterminismInvariantViolation) {
                    return StepStatus::Aborted {
                        tick: self.state.sim_tick,
                        reason: DeterminismViolationKind::RngCounterSaturated,
                    };
                }
                return StepStatus::Finished {
                    tick: self.state.sim_tick,
                };
            }
            EngineCursor::PendingForfeitFinalize { .. } => {
                return self.run_stage8(sink, false);
            }
            EngineCursor::PausedInPostWhistle {
                window_open_tick,
                ruling_id,
            } => {
                let closed = self.state.active_pending_ruling.as_ref().is_none_or(|r| {
                    matches!(r.window_state, ChallengeWindowState::ClosedCommitted)
                });
                if !closed {
                    let ws = self
                        .state
                        .active_pending_ruling
                        .as_ref()
                        .map_or(ChallengeWindowState::Open, |r| r.window_state);
                    return StepStatus::AwaitingPostWhistle {
                        window_open_tick,
                        ruling_id,
                        window_state: ws,
                    };
                }
                // Stage 6c -> Stage 7 -> Stage 8
                self.execute_commit_point();
                return self.finish_tick_with_dynamics(sink);
            }
            EngineCursor::ReadyForPreTick => {
                self.state.game_clock_ticked_this_step = false;
                self.transient_epv_centi = [0; 10];
                self.transient_debug_flags = [0; 10];
                self.transient_def_rule_idx = 0xFFFF;
                self.screen_observations = [None; 5];
                self.screen_used_this_tick = false;
            }
        }

        // Safety cap max_sim_ticks = 200_000
        if self.state.sim_tick >= MAX_SIM_TICKS {
            self.end_game_normal_or_cap(GameEndReason::MaxSimTicksExceeded);
            return self.run_stage8(sink, false);
        }

        // Decay transient ball FX flags and physical body-contact timers once per discrete step
        if self.state.ball_fx_timer_ds > 0 {
            self.state.ball_fx_timer_ds -= 1;
            if self.state.ball_fx_timer_ds == 0 {
                self.state.ball_fx_flags = 0;
            }
        }
        for c in self.state.slot_contact_timer_ds.iter_mut() {
            if *c > 0 {
                *c -= 1;
            }
        }

        // A committed stoppage ends off-ball routes before any policy is asked.
        self.release_routes_on_committed_stoppage();
        // Stage 1: policy controls run before the original PreTick command queue.
        self.apply_ready_policy_switches();
        let cur_tick = self.state.sim_tick;
        let ready = self
            .state
            .command_queue
            .pop_ready_for_tick_phase(cur_tick, CommandPhase::PreTick);
        for (idx, cmd) in ready.iter().enumerate() {
            if let CommandPayload::Player(PlayerCoachCommand::ForfeitMatch) = cmd.payload {
                // Emit 0x18 (0x0A) for remaining already-dequeued PreTick commands on this tick (<= 7)
                for rem in &ready[idx + 1..] {
                    self.push_event(GameRecordEventPayload::AnchoredCommandAbortedRecord {
                        ingress_seq: rem.ingress_seq,
                        side: rem.side as u8,
                        abort_reason_code: CommandAbortReason::SupercededByLaterForfeit as u8,
                        cmd_tag: rem.payload.cmd_tag(),
                    });
                }
                self.execute_forfeit_match(cmd.side, sink);
                return self.run_stage8(sink, false);
            }
            self.execute_pretick_command(*cmd);
        }

        // Handle 1-Tick DeadTime states (Timeout / PeriodBreak) directly
        if self.state.game_phase == GamePhase::Timeout {
            self.step_deadtime_timeout();
            return self.finish_tick_with_dynamics(sink);
        }
        if self.state.game_phase == GamePhase::PeriodBreak {
            self.step_deadtime_period_break();
            return self.finish_tick_with_dynamics(sink);
        }

        if self.state.game_phase == GamePhase::InboundSetup
            && self
                .state
                .inbound_context
                .as_ref()
                .is_some_and(|inbound| !inbound.inbound_touched_court_player)
        {
            self.consume_fiba_scoring_reviews();
        }

        // Stage 2: Coach & Rotation (AI subs on deadballs)
        self.execute_stage2_coach_and_rotation();
        if matches!(
            self.state.game_phase,
            GamePhase::FreeThrows | GamePhase::InboundSetup | GamePhase::JumpBall
        ) && self.check_fiba_loss_by_default()
        {
            return self.finish_tick_with_dynamics(sink);
        }

        // Stage 3 & 4 & 5 & 6a (with RNG budget protection)
        match self.execute_stages_3_to_6a() {
            Ok(()) => {}
            Err(rng_err) => return self.abort_match_determinism(rng_err, sink),
        }

        // Stage 6a check: if active_pending_ruling was created and system quota allows opening window
        if self.state.active_pending_ruling.is_some() {
            self.consume_fiba_scoring_reviews();
            if self.state.system_commands_accepted_count < MAX_SYSTEM_COMMANDS_PER_GAME {
                let r = self.state.active_pending_ruling.as_ref().unwrap();
                let rid = r.ruling_id;
                let ws = r.window_state;
                self.state.cursor = EngineCursor::PausedInPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                };
                self.emit_new_events_to_sink(sink);
                return StepStatus::AwaitingPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                    window_state: ws,
                };
            } else {
                let rid = self
                    .state
                    .active_pending_ruling
                    .as_ref()
                    .map_or(0, |r| r.ruling_id);
                self.pending_audit.warnings.push(
                    AuditWarning::SystemCommandQuotaExhaustedWindowBypassed {
                        tick: cur_tick,
                        ruling_id: rid,
                    },
                );
                if let Some(ref mut r) = self.state.active_pending_ruling {
                    r.window_state = ChallengeWindowState::ClosedCommitted;
                }
            }
        }

        // Stage 6c -> Stage 7 -> Stage 8
        self.execute_commit_point();
        let status = self.finish_tick_with_dynamics(sink);
        if let Some(owner_slot) = self.state.ball.owner_slot {
            let team = usize::from(owner_slot) / 5;
            let pos = usize::from(owner_slot) % 5;
            let roster = self.state.team_states[team].active_lineup_slots[pos];
            if roster != ROSTER_IDX_NONE {
                if let Some(actor) = self
                    .intent
                    .strict_policy
                    .as_mut()
                    .and_then(|state| state.actors[usize::from(roster)].as_mut())
                {
                    actor.movement = crate::intent::MoveCommitment::default();
                }
            }
        }
        status
    }

    pub fn set_decision_router(&mut self, router: crate::decision::DecisionRouter) {
        self.decision_router = router;
    }

    pub fn decision_router(&self) -> &crate::decision::DecisionRouter {
        &self.decision_router
    }

    pub fn decision_tape(&self) -> &[crate::decision::DecisionRecord] {
        &self.decision_tape
    }

    fn execute_stages_3_to_6a(&mut self) -> Result<(), RngBudgetExceeded> {
        match self.state.game_phase {
            GamePhase::JumpBall => self.step_jump_ball(),
            GamePhase::InboundSetup => self.step_inbound_setup(),
            GamePhase::FreeThrows => self.step_free_throws(),
            GamePhase::ShotInFlight => self.step_shot_in_flight(),
            GamePhase::ReboundScramble => self.step_rebound_scramble(),
            GamePhase::LiveBall => self.step_live_ball(),
            _ => Ok(()),
        }
    }

    pub(super) fn player_has_pending_shot(&self, roster: u8) -> bool {
        self.state
            .ball
            .pending_release
            .is_some_and(|pending| pending.shooter_roster_idx == roster)
    }

    pub(super) fn is_player_in_shot_ground_prep(&self, roster: u8) -> bool {
        self.state.shot_lifecycle.phase == ShotPhase::GroundPrep
            && self.player_has_pending_shot(roster)
    }

    /// Transition an active `GroundPrep` shot into `AirRise` once `takeoff_at_tick`
    /// is reached, immediately before vertical kinematics integrate upward flight.
    /// Legacy mid-windup states (`pending_release.is_some()` with `ShotPhase::None`)
    /// are intentionally skipped so pre-SHL1 V2 checkpoints retain legacy behavior.
    fn advance_shot_phase_before_vertical(&mut self) {
        if self.state.shot_lifecycle.phase != ShotPhase::GroundPrep {
            return;
        }
        let Some(pending) = self.state.ball.pending_release else {
            self.clear_pending_shot();
            return;
        };
        let Some(takeoff_tick) = self.state.shot_lifecycle.takeoff_at_tick else {
            return;
        };
        if self.state.sim_tick < takeoff_tick {
            return;
        }
        let Some(owner_slot) = self.state.ball.owner_slot else {
            self.clear_pending_shot();
            return;
        };
        let owner_team = usize::from(owner_slot) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[usize::from(owner_slot) % 5];
        if owner_r != pending.shooter_roster_idx || usize::from(owner_r) >= self.state.players.len()
        {
            self.clear_pending_shot();
            return;
        }
        let rank = usize::from(owner_r) % 15;
        let action_state = self.state.players[usize::from(owner_r)].action_state;
        let takeoff = self
            .teams
            .get(owner_team)
            .and_then(|team| team.players.get(rank))
            .map_or(2.2, |snap| {
                shot_forms::shot_takeoff_for_action(snap, action_state)
            });
        let sim_tick = self.state.sim_tick;
        let game_clock_ds = self.state.game_clock_ds;
        let shooter = &mut self.state.players[usize::from(owner_r)];
        if shooter.footwork.foot_touched_down_while_lifted
            && shooter.footwork.release_tick.is_none()
        {
            return;
        }
        let captured_snapshot = if self.shot_kinematics.is_some() {
            let attack_dir = crate::rules::attack_direction(self.state.quarter, owner_team);
            let rim_xy = self.geom.rim_xy(attack_dir);
            let horiz_speed_m_s = libm::hypot(shooter.vx_m_s, shooter.vy_m_s);
            let rim_dx = rim_xy.0 - shooter.x_m;
            let rim_dy = rim_xy.1 - shooter.y_m;
            let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
                let rim_angle = libm::atan2(rim_dy, rim_dx);
                crate::physics::wrap_angle_pi(rim_angle - shooter.facing_rad)
                    .abs()
                    .min(core::f64::consts::PI)
            } else {
                0.0
            };
            Some(crate::TakeoffKinematicsSnapshot {
                horiz_speed_m_s,
                facing_err_rad,
                takeoff_tick: sim_tick,
            })
        } else {
            None
        };
        self.state.shot_lifecycle.phase = ShotPhase::AirRise;
        self.state.shot_lifecycle.takeoff_snapshot = captured_snapshot;
        // The gather was already registered when the shot was committed. Keep
        // this pre-vertical transition free of a second gather side effect.
        shooter.footwork.gather_tick.get_or_insert(sim_tick);
        shooter
            .footwork
            .gather_game_clock_ds
            .get_or_insert(game_clock_ds);
        shooter.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        shooter.footwork.jump_tick = Some(sim_tick);
        if shooter.footwork.pivot_foot != PivotFoot::Unset {
            shooter.footwork.pivot_lifted_for_shot_or_pass = true;
        }
        shooter.footwork.foot_touched_down_while_lifted = false;
        shooter.footwork.release_tick = None;
        if shooter.z_m <= 0.0 && shooter.vz_m_s <= 0.0 {
            shooter.vz_m_s = takeoff;
        }
    }

    fn step_live_ball(&mut self) -> Result<(), RngBudgetExceeded> {
        // Preserve the previous tick's dribble-ball observation before owner sync rebuilds
        // the nominal bounce arc at the end of this tick.
        let previous_ball_state = self.state.ball.ball_state;
        let previous_ball_z_m = self.state.ball.position_m[2];
        self.advance_shot_phase_before_vertical();
        self.step_player_vertical_kinematics();
        // Advance clocks 1 tick (0.1 s)
        let (_, gc_exp, sc_exp) = advance_clocks_sub_ds(&mut self.state, 1.0);
        if gc_exp {
            self.handle_period_expiration();
            return Ok(());
        }
        if sc_exp {
            self.trigger_shot_clock_violation();
            return Ok(());
        }

        if self.state.possession_side.is_none() {
            self.step_loose_jump_ball();
            return Ok(());
        }

        // Handle PassFlight in progress with real 3D corridor interception, deflections, kicked balls, and bobbles
        if let Some(pass) = self.state.ball.pass_ctx.take() {
            return self.step_live_ball_pass_flight(pass);
        }

        let off_side = self.state.possession_side.unwrap_or(CommandSide::Home);
        let off_idx = off_side.team_index().unwrap_or(0);
        let def_idx = 1 - off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);

        // Step 3: Tactical Coordinator (transition window + cut/xout timers + role assignment + synchronized phase advancement)
        self.step_live_tactical_coordinator(off_idx, def_idx, attack_dir);

        // Update player positions with Swept CCD. The old play phase remains
        // active through this call so a contact on the handoff tick is consumed
        // by its existing screen assignment before the new node is committed.
        let contact_pairs = self.step_player_kinematics_and_ccd(off_idx, def_idx)?;
        self.commit_pending_play_phase(off_idx);
        self.update_grounded_oob_tracking();

        if let Some(owner_slot) = self.state.ball.owner_slot {
            self.step_live_ball_owner_rules_and_decision(
                LiveOwnerStepContext {
                    off_side,
                    off_idx,
                    def_idx,
                    owner_slot,
                    attack_dir,
                    previous_ball_state,
                    previous_ball_z_m,
                },
                contact_pairs.as_slice(),
            )?;
            // Ownership can change inside the owner/rules stage (catch, steal,
            // or pass completion). Remove any route that became stale in this
            // same tick, rather than waiting for the next movement window.
            if usize::from(owner_slot) / 5 == off_idx {
                let roster = self.state.team_states[off_idx].active_lineup_slots
                    [usize::from(owner_slot) % 5];
                if roster != ROSTER_IDX_NONE {
                    if let Some(actor) = self
                        .intent
                        .strict_policy
                        .as_mut()
                        .and_then(|state| state.actors[usize::from(roster)].as_mut())
                    {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }

        Ok(())
    }

    fn update_grounded_oob_tracking(&mut self) {
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let Some(r) = self.state.team_states[team_idx].roster_at(p_pos) else {
                    continue;
                };
                let p = &mut self.state.players[usize::from(r)];
                if p.z_m <= 0.02 {
                    if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                        p.oob_reentry_pending = true;
                    } else if libm::fabs(p.x_m) <= self.geom.half_length_m - 0.05
                        && libm::fabs(p.y_m) <= self.geom.half_width_m - 0.05
                    {
                        p.oob_reentry_pending = false;
                    }
                }
            }
        }
    }

    fn step_live_ball_owner_rules_and_decision(
        &mut self,
        ctx: LiveOwnerStepContext,
        contact_pairs: &[(u8, u8)],
    ) -> Result<(), RngBudgetExceeded> {
        let LiveOwnerStepContext {
            off_side,
            off_idx,
            def_idx,
            owner_slot,
            attack_dir,
            previous_ball_state,
            previous_ball_z_m,
        } = ctx;
        let owner_team = (owner_slot as usize) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[(owner_slot as usize) % 5];
        let (ox, oy, oz, o_vx, o_vy, o_oob, facing) = {
            let p = &self.state.players[owner_r as usize];
            (
                p.x_m,
                p.y_m,
                p.z_m,
                p.vx_m_s,
                p.vy_m_s,
                p.oob_reentry_pending,
                p.facing_rad,
            )
        };

        // 1. Live-ball Out-of-Bounds violation (`VIO_OOB`)
        if oz <= 0.02 && (self.geom.is_out_of_bounds(ox, oy) || o_oob) {
            self.trigger_oob_violation(ox, oy, Some(owner_slot), off_side, false, false);
            return Ok(());
        }

        // 2. Backcourt violation (`VIO_BACKCOURT`) & 8-second count (`VIO_8S`)
        let held_ball_x = ox + libm::cos(facing) * 0.28;
        if self.state.ball_in_frontcourt
            && oz <= 0.02
            && self.player_control_touches_backcourt(owner_team, owner_r, held_ball_x)
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, owner_r);
            return Ok(());
        }
        if !self.state.ball_in_frontcourt
            && self.player_control_is_in_frontcourt(owner_team, owner_r, held_ball_x)
        {
            self.state.ball_in_frontcourt = true;
            self.state.backcourt_8s_timer_ds = 0;
        } else if !self.state.ball_in_frontcourt && self.advance_backcourt_count(off_side, owner_r)
        {
            return Ok(());
        }

        // 3. Physical contact fouls (Charge / Blocking / Illegal Screen)
        if self.evaluate_live_contact_fouls(off_idx, def_idx, contact_pairs)? {
            return Ok(());
        }
        // 3b. Official error and flopping: independent referee-noise slots
        // (cid 0xFF -> slot 32, cid 0x0F -> slot 15) never shift a budgeted draw.
        if self.inadvertent_whistle_fires()? {
            return Ok(());
        }
        if self.flopping_fires(contact_pairs)? {
            return Ok(());
        }

        // 4. Live dribble carry/palming (mapped to the frozen generic traveling RuleCode)
        let ball_height_above_owner = previous_ball_z_m - oz;
        if previous_ball_state == BallState::Dribble
            && dribble_carry_violation(
                self.state.players[usize::from(owner_r)]
                    .footwork
                    .dribble_status,
                ball_height_above_owner,
                oz,
            )
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
            return Ok(());
        }

        // 5. Dribble step tracking & Travel violation (`VIO_TRAVEL`)
        {
            let spd = libm::hypot(o_vx, o_vy);
            let owner_p = &mut self.state.players[owner_r as usize];
            if Self::dribble_movement_counts(self.state.ball.ball_state, spd, owner_p.action_state)
            {
                owner_p.dribbles_since_catch = owner_p.dribbles_since_catch.saturating_add(1);
            }
            if owner_p.footwork.foot_touched_down_while_lifted
                && !crate::tactics::release_clears_pivot_lift(&owner_p.footwork)
            {
                self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                return Ok(());
            }
            if tracks_held_ball_footfalls(&owner_p.footwork) {
                let (px_m, py_m) = owner_p
                    .footwork
                    .pivot_pos_mm
                    .map_or((ox, oy), |(xmm, ymm)| {
                        (xmm as f64 / 1000.0, ymm as f64 / 1000.0)
                    });
                if libm::hypot(ox - px_m, oy - py_m) >= 0.95 {
                    // 移动方向偏向哪一侧由速度与朝向的叉积符号决定
                    let moving_left = o_vx * libm::sin(owner_p.facing_rad)
                        - o_vy * libm::cos(owner_p.facing_rad)
                        > 0.0;
                    let pivot_already_lifted = owner_p.footwork.pivot_lifted_for_shot_or_pass
                        && owner_p.footwork.release_tick.is_none();
                    let (pivot_foot, steps, outcome) =
                        crate::tactics::advance_footwork_step(&owner_p.footwork, moving_left);
                    owner_p.footwork.pivot_foot = pivot_foot;
                    owner_p.footwork.steps_since_gather = steps;
                    // A legal step by the non-pivot foot does not move the pivot's anchor.
                    if !pivot_already_lifted {
                        if let (Ok((qpx, _)), Ok((qpy, _))) = (quantize_mm(ox), quantize_mm(oy)) {
                            owner_p.footwork.pivot_pos_mm = Some((qpx, qpy));
                        }
                    }
                    match outcome {
                        crate::tactics::PivotOutcome::Travel => {
                            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                            return Ok(());
                        }
                        crate::tactics::PivotOutcome::MustRelease => {
                            owner_p.footwork.pivot_lifted_for_shot_or_pass = true;
                        }
                        crate::tactics::PivotOutcome::Legal => {}
                    }
                }
            }
        }

        // 6. NBA 5-second back-to-basket (`VIO_5S_POST`) & FIBA 5-second closely-guarded (`VIO_5S_CLOSELY_GUARDED`)
        if self.ruleset.clocks.back_to_basket_zone != 0
            && self.state.ball_in_frontcourt
            && self.state.game_clock_running
            && self.state.players[owner_r as usize].action_state == PlayerActionState::PostBackdown
            && (self.geom.half_length_m - ox * attack_dir) <= self.geom.paint_length_m
        {
            self.state.back_to_basket_timer_ds =
                self.state.back_to_basket_timer_ds.saturating_add(1);
            if self.state.back_to_basket_timer_ds >= 50 {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_POST, off_side, owner_r);
                return Ok(());
            }
        } else {
            self.state.back_to_basket_timer_ds = 0;
        }

        let mut closely_guarded_violation_pending = false;
        if self.ruleset.clocks.closely_guarded_5sec_enabled && self.state.game_clock_running {
            let is_holding = matches!(
                self.state.players[owner_r as usize].footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
                    | DribbleStatus::Gathered
                    | DribbleStatus::AirborneWithBall
            );
            let mut closely_guarded = false;
            for p_pos in 0..5 {
                let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let defender = &self.state.players[usize::from(dr)];
                let dx = ox - defender.x_m;
                let dy = oy - defender.y_m;
                let distance = libm::hypot(dx, dy);
                let facing_cosine = if distance > 1.0e-6 {
                    (libm::cos(defender.facing_rad) * dx + libm::sin(defender.facing_rad) * dy)
                        / distance
                } else {
                    1.0
                };
                let defender_speed = libm::hypot(defender.vx_m_s, defender.vy_m_s);
                let defender_grounded = defender.z_m <= 0.02 && defender.vz_m_s <= 0.0;
                let vertical_contest_airborne = defender.action_state
                    == PlayerActionState::ContestJump
                    && (defender.z_m > 0.02 || defender.vz_m_s > 0.05)
                    && defender_speed <= 0.75;
                let active_legal_guard = fiba_active_legal_guarding_position(
                    defender.lgp_established_tick.is_some(),
                    defender_speed,
                    facing_cosine,
                    defender_grounded,
                    vertical_contest_airborne,
                );
                closely_guarded |= fiba_closely_guarded(
                    self.state.players[usize::from(owner_r)]
                        .footwork
                        .dribble_status,
                    distance,
                    active_legal_guard,
                );
            }
            let (next_timer, violation) = advance_fiba_closely_guarded_timer(
                self.state.closely_guarded_timer_ds,
                is_holding && closely_guarded,
            );
            self.state.closely_guarded_timer_ds = next_timer;
            closely_guarded_violation_pending = violation;
        } else {
            self.state.closely_guarded_timer_ds = 0;
        }

        // Stage 3.5: Asynchronous L3 off-ball (4 attackers) & defense (5 defenders) intent decisions.
        // Only run when a custom provider is registered for that side/kind so default native
        // playbook spacing and defensive shell physics remain unaltered.
        if self.decision_router.has_custom_provider(
            Self::policy_side(off_idx),
            crate::decision::DecisionKind::OffBallDecision,
        ) {
            self.step_offball_decisions(off_idx);
        }
        if self.decision_router.has_custom_provider(
            Self::policy_side(def_idx),
            crate::decision::DecisionKind::DefensiveDecision,
        ) {
            self.step_defense_decisions(def_idx);
        }

        // Stage 4: Ball-handler EPV / Endgame WP decision!
        self.evaluate_ball_handler_decision(
            off_idx,
            def_idx,
            owner_slot,
            owner_r,
            (ox, oy),
            attack_dir,
        )?;
        if !self.screen_has_live_handler(off_idx, usize::from(owner_slot) % 5) {
            self.revoke_onball_screen(off_idx, usize::from(owner_slot) % 5);
        }
        if closely_guarded_violation_pending {
            let shooter_winding_up = self.player_has_pending_shot(owner_r);
            let shot_started = self.state.ball.shot_ctx.as_ref().is_some_and(|shot| {
                shot.shooter_roster_idx == owner_r && shot.release_tick == self.state.sim_tick
            });
            let dribble_started = self.state.players[usize::from(owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Dribbling
                || matches!(
                    self.state.players[usize::from(owner_r)].action_state,
                    PlayerActionState::Drive | PlayerActionState::Dribble
                );
            let possession_still_unacted = self.state.game_phase == GamePhase::LiveBall
                && self.state.ball.owner_slot == Some(owner_slot)
                && !shooter_winding_up
                && !shot_started
                && !dribble_started;
            if possession_still_unacted {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_CLOSELY_GUARDED, off_side, owner_r);
                return Ok(());
            }
            self.state.closely_guarded_timer_ds = 0;
        }
        self.check_paint_clocks(off_side);

        Ok(())
    }

    fn step_player_kinematics_and_ccd(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Result<ContactPairs, RngBudgetExceeded> {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let owner_slot_opt = self.state.ball.owner_slot;
        let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
        let ball_vel = (
            self.state.ball.velocity_m_s[0],
            self.state.ball.velocity_m_s[1],
        );
        let receiver_pos = self
            .state
            .ball
            .pass_ctx
            .filter(|pass| {
                pass.target_slot.team_index() == off_idx && pass.target_slot != pass.passer_slot
            })
            .map(|pass| pass.target_slot.lineup_pos());
        let handler_pos_opt = owner_slot_opt.map(|slot| usize::from(slot) % 5);
        let passer_pos = self
            .state
            .ball
            .pass_ctx
            .filter(|pass| pass.passer_slot.team_index() == off_idx)
            .map(|pass| pass.passer_slot.lineup_pos());
        let handler_pos_idx = if self.state.transition_window_ds[off_idx] > 0 {
            handler_pos_opt.or(passer_pos).or(receiver_pos)
        } else {
            handler_pos_opt.or(receiver_pos)
        }
        .unwrap_or(0);
        if let Some(handler) = handler_pos_opt.or(passer_pos) {
            self.lock_transition_lanes(off_idx, handler);
        }
        let in_frontcourt = self.state.ball_in_frontcourt;
        let score_deficit = i32::from(self.state.team_states[off_idx].score_on_court)
            - i32::from(self.state.team_states[def_idx].score_on_court);
        let full_press = if self.state.full_court_press[def_idx] {
            true
        } else {
            let observation = self.team_policy_observation(def_idx);
            let proposed = execution_hooks::decide_without_rng(
                self.policies
                    .at::<execution_hooks::FullCourtPress>(observation.side),
                &observation,
                &[false, true],
                &self.teams[def_idx].tactics.full_court_press_clutch,
                |&clutch| {
                    Some(
                        clutch
                            && observation.quarter >= 4
                            && observation.game_clock_ds <= 1200
                            && (1..=12).contains(&score_deficit),
                    )
                },
                |_| true,
            );
            let mut use_press = self
                .accept_policy::<execution_hooks::FullCourtPress>(def_idx, proposed)
                .unwrap_or(false);
            let has_custom_press_scheme = self.decision_router.has_custom_provider(
                observation.side,
                crate::decision::DecisionKind::DefenseScheme,
            );
            if !in_frontcourt
                && self.state.possession_tick == 1
                && self.decision_router.should_invoke(
                    observation.side,
                    crate::decision::DecisionKind::DefenseScheme,
                )
            {
                let mut pctx = std::collections::BTreeMap::new();
                pctx.insert(
                    "situation".to_string(),
                    "full_court_press_check".to_string(),
                );
                pctx.insert("score_deficit".to_string(), score_deficit.to_string());
                let legal = vec![
                    crate::decision::LegalAction {
                        id: "halfcourt_defense".to_string(),
                        label: "Halfcourt Defense".to_string(),
                        description: "Drop back into standard halfcourt defensive shell"
                            .to_string(),
                        code_score: Some(if use_press { 0.35 } else { 0.85 }),
                    },
                    crate::decision::LegalAction {
                        id: "enable_full_court_press".to_string(),
                        label: "Enable Full Court Press".to_string(),
                        description: "Apply full-court pressure on backcourt ball advance"
                            .to_string(),
                        code_score: Some(if use_press { 0.85 } else { 0.25 }),
                    },
                ];
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_decision(
                    def_idx,
                    crate::decision::DecisionKind::DefenseScheme,
                    None,
                    "Decide whether to apply a full-court press or drop into halfcourt defense.",
                    legal,
                    pctx,
                    &mut rng,
                ) {
                    if has_custom_press_scheme {
                        use_press = chosen_id == "enable_full_court_press";
                    }
                }
            }
            use_press
        };

        let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
        let (handler_xy, handler_is_driving) = if handler_r != ROSTER_IDX_NONE {
            let hp = &self.state.players[handler_r as usize];
            (
                (hp.x_m, hp.y_m),
                owner_slot_opt.is_some()
                    && hp.action_state == PlayerActionState::Drive
                    && hp.action_timer_ds > 0,
            )
        } else {
            (ball_xy, false)
        };

        let pb_index = self
            .playbooks
            .iter()
            .position(|p| p.play_id == self.state.active_play_id[off_idx]);

        let mut off_xy = [(0.0_f64, 0.0_f64); 5];
        let mut off_active = [false; 5];
        let mut def_xy = [(0.0_f64, 0.0_f64); 5];
        let mut def_active = [false; 5];
        for i in 0..5 {
            let or = self.state.team_states[off_idx].active_lineup_slots[i];
            if or != ROSTER_IDX_NONE {
                off_active[i] = true;
                off_xy[i] = (
                    self.state.players[or as usize].x_m,
                    self.state.players[or as usize].y_m,
                );
            }
            let dr = self.state.team_states[def_idx].active_lineup_slots[i];
            if dr != ROSTER_IDX_NONE {
                def_active[i] = true;
                def_xy[i] = (
                    self.state.players[dr as usize].x_m,
                    self.state.players[dr as usize].y_m,
                );
            }
        }
        let handler_perim_ok = self
            .geom
            .dist_to_rim(handler_xy.0, handler_xy.1, attack_dir)
            > 3.6;

        let screens = self.resolve_kinematic_screens(&KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            passer_pos,
            handler_perim_ok,
            handler_xy,
            pb_index,
            off_xy: &off_xy,
            off_active: &off_active,
        });
        let active_ball_screen = screens.active_ball_screen;
        let offball_screens_buf = screens.offball_screens_buf;
        let offball_screen_count = screens.offball_screen_count;
        let active_screener_pos = screens.nearby_screen.map(|(s, _)| s);
        let active_screen_target_pos = screens.nearby_screen.map(|(_, t)| t);
        let active_screen_xy = active_screener_pos.map(|s| off_xy[s]);

        // 防守协调在防守模块内完成，这里只接收可观测结果
        let coordination = self.coordinate_defense(
            def_idx,
            off_idx,
            handler_pos_idx,
            handler_r,
            handler_xy,
            handler_is_driving,
            in_frontcourt,
            active_ball_screen,
            active_screener_pos,
            active_screen_target_pos,
            active_screen_xy,
            full_press,
            &off_xy,
            &def_xy,
            &def_active,
            attack_dir,
        );
        #[cfg(test)]
        {
            self.defense_responsibility_probe[def_idx] = Some(coordination.probe);
        }
        // Paint occupancy by non-screener offensive players (public court observation)
        let paint_occupied = (0..5)
            .filter(|&p_pos| {
                if active_screener_pos == Some(p_pos) {
                    return false;
                }
                let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                r != ROSTER_IDX_NONE
                    && self.geom.dist_to_rim(
                        self.state.players[r as usize].x_m,
                        self.state.players[r as usize].y_m,
                        attack_dir,
                    ) < 3.8
            })
            .count()
            >= 1;
        let visible_defenders = core::array::from_fn(|i| def_active[i].then_some(def_xy[i]));
        let observed_pnr_cov = active_screen_xy.and_then(|screen| {
            observe_pnr_coverage(handler_xy, screen, &visible_defenders, attack_dir)
        });
        self.intent.observed_coverage[off_idx] =
            observed_pnr_cov.map_or(SELF_COACH_NONE, |kind| kind as u8);
        let visible_handler_def_xy =
            nearest_visible_defender(&visible_defenders, handler_xy, attack_dir);
        let initial_active_cutter_count: usize = (0..5)
            .filter(|&p_pos| {
                let rr = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                rr != ROSTER_IDX_NONE
                    && self.state.players[rr as usize].offball_cut_timer_ds > 0
                    && matches!(
                        self.state.players[rr as usize].offball_cut_kind,
                        1 | 2 | 4 | 5
                    )
            })
            .count();
        let strict_offball = self.strict_offball_slots(
            off_idx,
            self.state
                .ball
                .owner_slot
                .filter(|slot| usize::from(*slot) / 5 == off_idx)
                .map(|slot| usize::from(slot) % 5)
                .or(handler_pos_opt),
        );
        // Re-check committed control from the authoritative owner slot at the
        // same boundary that builds off-ball plans; slot metadata can lag it.
        let committed_owner_pos = self
            .state
            .ball
            .owner_slot
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map(|slot| usize::from(slot) % 5);
        // The in-flight receiver's catch target is kernel-owned. They are still
        // asked, but the accepted route never replaces that execution target.
        let engine_owned_slots: [bool; 5] = core::array::from_fn(|slot| receiver_pos == Some(slot));

        let mut kinematic_plans = self.compute_kinematic_plans(KinematicPlanContext {
            off_idx,
            def_idx,
            in_frontcourt,
            full_press,
            owner_slot_opt,
            handler_pos_idx,
            handler_xy,
            handler_is_driving,
            receiver_pos,
            ball_xy,
            ball_vel,
            attack_dir,
            rim_xy,
            pb_index,
            paint_occupied,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens: &offball_screens_buf[..offball_screen_count],
            off_xy: &off_xy,
            off_active: &off_active,
            def_xy: &def_xy,
            def_active: &def_active,
            visible_handler_def_xy,
            coordination: &coordination,
            strict_offball,
            initial_active_cutter_count,
        });
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let mut is_screen_or_dho = [false; 5];
        if let Some((sp, tp)) = active_ball_screen {
            is_screen_or_dho[sp.min(4)] = true;
            is_screen_or_dho[tp.min(4)] = true;
        }
        for screen in &offball_screens_buf[..offball_screen_count] {
            is_screen_or_dho[screen.screener_pos.min(4)] = true;
            is_screen_or_dho[screen.cutter_pos.min(4)] = true;
        }
        if let Some(ph) = phase_opt {
            for r_i in 0..5 {
                let Some(pos_i) = self.state.slot_bindings[off_idx].slot_for_role(r_i) else {
                    continue;
                };
                let act_i = ph.actions[r_i];
                if act_i.0 == 5 {
                    is_screen_or_dho[pos_i] = true;
                    if let Some(tgt_i) =
                        self.state.slot_bindings[off_idx].slot_for_role(act_i.3 as usize)
                    {
                        is_screen_or_dho[tgt_i] = true;
                    }
                }
            }
        }
        if strict_offball.contains(&true) {
            self.apply_strict_offball(
                strict_policy::StrictOffballSlots {
                    off: off_idx,
                    enabled: strict_offball,
                    engine_owned: engine_owned_slots,
                    must_exit: &kinematic_plans.must_exit_paint,
                },
                active_ball_screen,
                &offball_screens_buf[..offball_screen_count],
                &mut kinematic_plans.plans,
            );
            if let Some(owner_pos) = committed_owner_pos {
                let owner_r = self.state.team_states[off_idx].active_lineup_slots[owner_pos];
                if owner_r != ROSTER_IDX_NONE {
                    if let Some(actor) = self
                        .intent
                        .strict_policy
                        .as_mut()
                        .and_then(|state| state.actors[usize::from(owner_r)].as_mut())
                    {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }
        // 进攻目标分离在前后场均生效：普通队友 2.5 m，掩护 / 递手参与者 1.95 m
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            if let Some((x, y, _, _, _)) = kinematic_plans.plans[p_pos] {
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    0,
                    x,
                    y,
                    0.0,
                    0.0,
                );
            }
        }
        // L1 movement consumes committed L3 off-ball intent targets for free off-ball attackers
        for p_pos in 0..5 {
            if handler_pos_opt == Some(p_pos)
                || engine_owned_slots[p_pos]
                || is_screen_or_dho[p_pos]
                || kinematic_plans.must_exit_paint[p_pos]
            {
                continue;
            }
            let rr = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if rr == ROSTER_IDX_NONE {
                continue;
            }
            if let (Some([ix, iy]), Some((ref mut tx, ref mut ty, _, ref mut spd, _))) = (
                self.offball_intent_target_xy(off_idx, rr),
                kinematic_plans.plans[off_idx * 5 + p_pos].as_mut(),
            ) {
                let (bx, by) = self
                    .geom
                    .inbounds_nav_bounds(0.85)
                    .clamp(*tx * 0.35 + ix * 0.65, *ty * 0.35 + iy * 0.65);
                *tx = bx;
                *ty = by;
                let pr = &self.state.players[usize::from(rr)];
                if *spd < 0.45 && libm::hypot(*tx - pr.x_m, *ty - pr.y_m) > 0.35 {
                    *spd = 0.52;
                }
            }
        }
        self.separate_offensive_targets(
            offense::TargetSeparationContext {
                off_idx,
                handler_pos: handler_pos_opt,
                receiver_pos,
                is_screen_or_dho: &is_screen_or_dho,
                must_exit_paint: &kinematic_plans.must_exit_paint,
                off_xy: &off_xy,
                off_active: &off_active,
                attack_dir,
                in_frontcourt,
            },
            &mut kinematic_plans.plans,
        );
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            if let Some((x, y, _, _, _)) = kinematic_plans.plans[p_pos] {
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    1,
                    x,
                    y,
                    0.0,
                    0.0,
                );
            }
        }
        if self.shot_kinematics.is_some() {
            let prev_osh = self
                .state
                .offball_spacing_hysteresis
                .as_deref()
                .copied()
                .filter(|o| o.possession_id == self.state.possession_id);
            let mut next_osh = crate::state::OffballSpacingHysteresis {
                possession_id: self.state.possession_id,
                active_mask: 0,
                target_xy_m: [[0.0; 2]; 5],
                hold_ticks: [0; 5],
            };
            for p_pos in 0..5 {
                let slot_u8 = (off_idx * 5 + p_pos) as u8;
                let exempt = owner_slot_opt == Some(slot_u8)
                    || receiver_pos == Some(p_pos)
                    || is_screen_or_dho[p_pos]
                    || kinematic_plans.cut_triggers[p_pos].is_some()
                    || kinematic_plans.immediate_lane_exit[p_pos]
                    || kinematic_plans.must_exit_paint[p_pos];
                if exempt {
                    continue;
                }
                if let Some((nx, ny, spd, urgency, reason)) = kinematic_plans.plans[p_pos] {
                    if !nx.is_finite() || !ny.is_finite() || nx.abs() > 20.0 || ny.abs() > 15.0 {
                        continue;
                    }
                    let crowded_with_teammate = (0..5).any(|other| {
                        other != p_pos
                            && off_active[other]
                            && libm::hypot(
                                off_xy[p_pos].0 - off_xy[other].0,
                                off_xy[p_pos].1 - off_xy[other].1,
                            ) < 2.40
                    });
                    if crowded_with_teammate {
                        continue;
                    }
                    let bit = 1u8 << p_pos;
                    if let Some(prev) = prev_osh {
                        let max_hold = if handler_is_driving { 4 } else { 8 };
                        if (prev.active_mask & bit) != 0 && prev.hold_ticks[p_pos] < max_hold {
                            let [lx, ly] = prev.target_xy_m[p_pos];
                            if libm::hypot(nx - lx, ny - ly) < 0.55 {
                                kinematic_plans.plans[p_pos] = Some((lx, ly, spd, urgency, reason));
                                next_osh.active_mask |= bit;
                                next_osh.target_xy_m[p_pos] = [lx, ly];
                                next_osh.hold_ticks[p_pos] =
                                    prev.hold_ticks[p_pos].saturating_add(1);
                                continue;
                            }
                        }
                    }
                    next_osh.active_mask |= bit;
                    next_osh.target_xy_m[p_pos] = [nx, ny];
                    next_osh.hold_ticks[p_pos] = 1;
                }
            }
            self.state.offball_spacing_hysteresis = if next_osh.active_mask == 0 {
                None
            } else {
                Some(Box::new(next_osh))
            };
        }

        for (p_pos, &trigger) in kinematic_plans.cut_triggers.iter().enumerate() {
            if let Some((ck, ct, cs)) = trigger {
                let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                if r != ROSTER_IDX_NONE {
                    let op = &mut self.state.players[r as usize];
                    if op.offball_cut_timer_ds == 0 {
                        op.offball_cut_kind = ck;
                        op.offball_cut_timer_ds = ct;
                        op.offball_cut_side = cs;
                    }
                }
            }
        }

        let mut batch = self.build_ccd_actors(CcdBuildContext {
            off_idx,
            def_idx,
            in_frontcourt,
            handler_is_driving,
            owner_slot_opt,
            receiver_pos,
            ball_xy,
            attack_dir,
            rim_xy,
            coordination: &coordination,
            off_xy: &off_xy,
            off_active: &off_active,
            plans: &kinematic_plans.plans,
            immediate_lane_exit: &kinematic_plans.immediate_lane_exit,
            must_exit_paint: &kinematic_plans.must_exit_paint,
            is_screen_or_dho: &is_screen_or_dho,
        });

        // 进攻球员速度级分离在 CCD 之前施加，保证队友之间保持 2.0 m 的预测间距
        #[cfg(any(test, feature = "baseline-probe"))]
        let before_sep: [(f64, f64); 5] = core::array::from_fn(|p| {
            let i = batch.off_actor_idx[p];
            if i == usize::MAX {
                (0.0, 0.0)
            } else {
                (batch.actors[i].vx, batch.actors[i].vy)
            }
        });
        let mut exempt_pairs = offense::ActiveTeammatePairs::EMPTY;
        if self.shot_kinematics.is_some() {
            let can_exempt = |a: usize, b: usize| -> bool {
                if a >= 5 || b >= 5 || a == b || !off_active[a] || !off_active[b] {
                    return false;
                }
                let d = libm::hypot(off_xy[a].0 - off_xy[b].0, off_xy[a].1 - off_xy[b].1);
                // Preserve tight screen/DHO rubs (1.85..=2.20 m) while still letting
                // soft separation prevent crowding (< 1.85 m).
                (1.95..=2.20).contains(&d)
            };
            if let Some((scr, usr)) = active_ball_screen {
                if can_exempt(scr, usr) {
                    exempt_pairs.insert(scr, usr);
                }
            }
            for obs in &offball_screens_buf[..offball_screen_count] {
                if can_exempt(obs.screener_pos, obs.cutter_pos) {
                    exempt_pairs.insert(obs.screener_pos, obs.cutter_pos);
                }
            }
            if let Some(hp) = handler_pos_opt {
                for (p_pos, &is_dho) in is_screen_or_dho.iter().enumerate() {
                    if is_dho && p_pos != hp && can_exempt(hp, p_pos) {
                        exempt_pairs.insert(hp, p_pos);
                    }
                }
            }
        }
        self.enforce_offensive_separation(
            off_idx,
            handler_pos_opt,
            receiver_pos,
            &batch.off_holding_screen,
            &kinematic_plans.must_exit_paint,
            exempt_pairs,
            &batch.off_caps,
            &batch.off_navigation,
            &mut batch.actors[..batch.actor_count],
            &batch.off_actor_idx,
        );
        #[cfg(any(test, feature = "baseline-probe"))]
        for (p_pos, &(prev_vx, prev_vy)) in before_sep.iter().enumerate() {
            let i = batch.off_actor_idx[p_pos];
            if i != usize::MAX {
                let a = batch.actors[i];
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    baseline_probe::stage::POST_STEERING,
                    a.x,
                    a.y,
                    a.vx,
                    a.vy,
                );
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    baseline_probe::stage::VEL_SEP_DELTA,
                    a.x,
                    a.y,
                    a.vx - prev_vx,
                    a.vy - prev_vy,
                );
            }
        }
        let contact_pairs = self.run_ccd_on_actors(&mut batch.actors[..batch.actor_count]);
        if strict_offball.contains(&true) {
            self.record_strict_screen_contacts(off_idx, strict_offball, contact_pairs.as_slice());
        }
        self.observe_screen_tick(
            off_idx,
            active_ball_screen,
            &offball_screens_buf[..offball_screen_count],
            contact_pairs.as_slice(),
            &off_xy,
            &def_xy,
        );
        self.sync_ball_with_owner();
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            let roster = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if roster != ROSTER_IDX_NONE {
                let player = self.state.players[usize::from(roster)];
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    7,
                    player.x_m,
                    player.y_m,
                    player.vx_m_s,
                    player.vy_m_s,
                );
            }
        }

        Ok(contact_pairs)
    }

    // Sync ball with owner if held/dribbled with natural dribble bounce
    fn sync_ball_with_owner(&mut self) {
        if let Some(os) = self.state.ball.owner_slot {
            let team_idx = (os as usize) / 5;
            let r = self.state.team_states[team_idx].active_lineup_slots[(os as usize) % 5];
            if r != ROSTER_IDX_NONE {
                let pr = &self.state.players[r as usize];
                let in_shot_motion = pr.shot_windup_ticks > 0 || self.player_has_pending_shot(r);
                let z = if self.is_player_in_shot_ground_prep(r) {
                    1.30
                } else if in_shot_motion || pr.action_state == PlayerActionState::PumpFake {
                    let reach = self.teams[team_idx].players[usize::from(r) % 15]
                        .physical
                        .standing_reach_cm;
                    reach * 0.009
                } else if pr.footwork.dribble_status == DribbleStatus::Dribbling {
                    0.82 + 0.30
                        * libm::fabs(libm::sin(
                            f64::from(self.state.sim_tick) * DRIBBLE_BOUNCE_PHASE_RAD_PER_TICK,
                        ))
                } else {
                    1.22
                };
                let (bx, by) = self.geom.inbounds_nav_bounds(0.08).clamp(
                    pr.x_m + libm::cos(pr.facing_rad) * 0.28,
                    pr.y_m + libm::sin(pr.facing_rad) * 0.28,
                );
                self.state.ball.position_m = [bx, by, z + pr.z_m];
                self.state.ball.ball_state = if pr.footwork.dribble_status
                    == DribbleStatus::Dribbling
                    && !in_shot_motion
                    && pr.pump_fake_ticks == 0
                {
                    BallState::Dribble
                } else {
                    BallState::Held
                };
            }
        }
    }
}

struct LiveOwnerStepContext {
    off_side: CommandSide,
    off_idx: usize,
    def_idx: usize,
    owner_slot: u8,
    attack_dir: f64,
    previous_ball_state: BallState,
    previous_ball_z_m: f64,
}

pub(in crate::engine) fn nearest_visible_defender(
    visible_defenders: &[Option<(f64, f64)>; 5],
    target: (f64, f64),
    attack_dir: f64,
) -> (f64, f64) {
    visible_defenders
        .iter()
        .flatten()
        .copied()
        .min_by(|a, b| {
            let distance = |p: (f64, f64)| (p.0 - target.0).powi(2) + (p.1 - target.1).powi(2);
            distance(*a).total_cmp(&distance(*b))
        })
        .unwrap_or((target.0 + attack_dir, target.1))
}

#[cfg(test)]
mod dribble_movement_counts_tests {
    use super::{BallState, PlayerActionState, SimulationEngine};

    #[test]
    fn only_a_moving_dribble_counts_as_a_dribble() {
        // Held ball: the catch settle and the shot windup are not dribbles,
        // even when the player still moves or is in a drive gather.
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Catch
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Drive
        ));
        // A live dribble counts when the handler moves or drives, not when idle.
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            2.0,
            PlayerActionState::Idle
        ));
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Drive
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Idle
        ));
    }
}
