//! 引擎初始化、球队与球员初始状态构建、检查点快照恢复及只读战术观测。

use super::l3_cognition::PlayerHarness;
use super::l4_coach::coach_intent::{CoachIntent, DefensePlaybooks, TeamDefensePlan};
use super::{
    EngineInitError, OffBallScreen, OffenseInspection, SimulationEngine,
    MAX_CONCURRENT_OFFBALL_SCREENS,
};
use crate::canonical_le_bytes::CanonicalLeBytes;
use crate::decision;
use crate::execution_hooks::{self, MatchPolicies, PolicyRejection};
use crate::intent_state::EngineIntentState;
use crate::model::{
    AuditGroundTruthRecord, BoundedTickEventBuf, ChallengeWindowSnapshotV1, DebugOverlayFrameV1,
    EngineCheckpointSnapshotV2, NullSimSink, PublicFrameV1, SimSink, SUB_DS_UNITS,
};
use crate::physics::{CcdDebugHooks, CourtGeometry};
use crate::rng::Philox4x32_10;
use crate::{commands::*, config_ir::*, enums::*, events::*, state::*};

impl SimulationEngine {
    pub fn new(
        init_spec: &MatchInitSpecV2,
        sink: &mut impl SimSink,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_policies(init_spec, sink, MatchPolicies::default())
    }

    /// Starts a new match with prevalidated native policy bindings. Existing
    /// replay/checkpoint constructors continue to use legacy policies.
    pub fn new_with_policies(
        init_spec: &MatchInitSpecV2,
        sink: &mut impl SimSink,
        policies: MatchPolicies,
    ) -> Result<Self, EngineInitError> {
        if init_spec.schema_version != MATCH_INIT_SCHEMA_VERSION {
            return Err(EngineInitError::InvalidInitSchema(init_spec.schema_version));
        }
        if init_spec
            .defenses
            .iter()
            .any(|plan| plan.validate().is_err())
        {
            return Err(EngineInitError::InvalidDefenseGameplan);
        }
        if init_spec.tactical_catalog.as_ref().is_some_and(|catalog| {
            catalog.validate().is_err()
                || catalog.team_gameplans.iter().any(|plan| {
                    usize::from(plan.defense_gameplan_id) >= init_spec.defenses.len()
                        || plan
                            .defense_situational_overrides
                            .iter()
                            .any(|o| usize::from(o.defense_gameplan_id) >= init_spec.defenses.len())
                })
        }) {
            return Err(EngineInitError::InvalidTacticalCatalog);
        }
        let mut first_policy_rejection = None;
        let spec_bytes = init_spec.to_canonical_le_bytes();
        if spec_bytes.len() > MAX_INIT_SPEC_BYTES {
            return Err(EngineInitError::InitSpecTooLarge {
                bytes: spec_bytes.len(),
                limit: MAX_INIT_SPEC_BYTES,
            });
        }
        if init_spec.home_team.players.len() < 2
            || init_spec.home_team.players.len()
                > init_spec.ruleset.roster.max_team_players as usize
        {
            return Err(EngineInitError::InvalidRosterCount { side: 0 });
        }
        if init_spec.away_team.players.len() < 2
            || init_spec.away_team.players.len()
                > init_spec.ruleset.roster.max_team_players as usize
        {
            return Err(EngineInitError::InvalidRosterCount { side: 1 });
        }
        if !init_spec.tunables.physics_parameters_are_safe() {
            return Err(EngineInitError::InvalidPhysicsTunables);
        }
        if let Some(sk) = init_spec.shot_kinematics {
            sk.validate()?;
        }
        let geom = CourtGeometry::from_rules(&init_spec.ruleset.court);
        if init_spec.ruleset.court.length_m < 28.0
            || init_spec.ruleset.court.length_m > 50.0
            || init_spec.ruleset.court.width_m < 15.0
            || init_spec.ruleset.court.width_m > 30.0
            || init_spec.ruleset.court.oob_runoff_m < 2.0
            || init_spec.ruleset.court.oob_runoff_m > 6.0
        {
            return Err(EngineInitError::InvalidCourtRules(
                "court bounds out of range",
            ));
        }

        let canonical_team_ids = match init_spec.canonical_team_id_override {
            Some(ids) => ids,
            None => {
                if init_spec.home_team.team_id <= init_spec.away_team.team_id {
                    [0, 1]
                } else {
                    [1, 0]
                }
            }
        };

        let philox_key = Philox4x32_10::key_from_seed(init_spec.seed);
        let q_ds = init_spec.ruleset.clocks.quarter_sec * 10;
        let q_10us = (q_ds as u32) * SUB_DS_UNITS;
        // No explicit coach override: use the declared situational profile.
        let default_play = PlayId::from_str_lossy("freelance");
        let mut pick_initial_play = |team: &CompiledTeamSnapshot, side| -> PlayId {
            let policy = policies.at::<execution_hooks::InitialPlay>(side);
            let observation = execution_hooks::TeamDecision {
                side,
                game_clock_ds: q_ds,
                shot_clock_ds: None,
                quarter: 1,
                score: [0; 2],
                lineup: core::array::from_fn(|i| (i < team.players.len()).then_some(i as u8)),
            };
            let candidates: Vec<_> = init_spec
                .tactical_catalog
                .iter()
                .flat_map(|catalog| &catalog.actions)
                .map(|action| action.name)
                .collect();
            let result = execution_hooks::decide_without_rng(
                policy,
                &observation,
                &candidates,
                &(),
                |_| None,
                |action| candidates.contains(action),
            );
            match result {
                Ok(chosen) => chosen.unwrap_or(default_play),
                Err(error) => {
                    first_policy_rejection.get_or_insert(PolicyRejection {
                        tick: 0,
                        side,
                        point: execution_hooks::DecisionPointId::InitialPlay,
                        error,
                    });
                    default_play
                }
            }
        };
        let home_init_play = pick_initial_play(&init_spec.home_team, decision::TeamSide::Home);
        let away_init_play = pick_initial_play(&init_spec.away_team, decision::TeamSide::Away);

        let mut players = [PlayerRuntimeState::default(); 30];
        let mut active_lineups = [[ROSTER_IDX_NONE; 5]; 2];
        for (team_idx, team) in [&init_spec.home_team, &init_spec.away_team]
            .iter()
            .enumerate()
        {
            let offset = team_idx * 15;
            for (rank, p_spec) in team.players.iter().enumerate().take(15) {
                let r = offset + rank;
                players[r].is_present = true;
                players[r].decision_clock = crate::decision::PlayerDecisionClock::new(
                    crate::decision::CognitiveBounds::from_attributes(&p_spec.attributes.0),
                );
                if rank < 5 {
                    let slot = (team_idx * 5 + rank) as u8;
                    players[r].on_court_slot = Some(slot);
                    active_lineups[team_idx][rank] = r as u8;
                    // Tip-off center-circle alignment: pos 4 (Center) near center circle, others spaced naturally
                    let sign = if team_idx == 0 { -1.0 } else { 1.0 };
                    let (dx, dy) = match rank {
                        0 => (2.9, 0.0),
                        1 => (2.4, -2.8),
                        2 => (2.4, 2.8),
                        3 => (4.2, -1.6),
                        _ => (0.65, 0.0),
                    };
                    players[r].x_m = sign * dx;
                    players[r].y_m = sign * dy;
                    players[r].facing_rad = if team_idx == 0 {
                        0.0
                    } else {
                        core::f64::consts::PI
                    };
                }
            }
        }

        let initial_timeouts =
            if init_spec.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29 {
                init_spec.ruleset.timeouts.h1_to
            } else {
                init_spec.ruleset.timeouts.q_total_to
            };

        let state = GameState {
            sim_tick: 0,
            quarter: 1,
            game_clock_rem_10us: q_10us,
            game_clock_ds: q_ds,
            game_clock_running: false,
            game_clock_ticked_this_step: false,
            q1_game_clock_ever_started: false,
            shot_clock_rem_10us: None,
            shot_clock_ds: None,
            shot_clock_running: false,
            ball_in_frontcourt: false,
            backcourt_8s_timer_ds: 0,
            closely_guarded_timer_ds: 0,
            back_to_basket_timer_ds: 0,
            comments_iil_origin_clocks: None,
            possession_id: 0,
            possession_tick: 0,
            possession_side: None,
            possession_arrow: CommandSide::Home,
            opening_tip_winner: None,
            mandatory_timeout_state: MandatoryTimeoutState::default(),
            rng_sample_counters: RngSampleCounters::default(),
            next_ingress_seq: 1,
            player_commands_accepted_count: 0,
            system_commands_accepted_count: 0,
            replay_manifest_projected_bytes: spec_bytes.len() as u32,
            next_ruling_id: 1,
            next_event_seq: 1,
            next_shot_id: 1,
            next_foul_out_seq: 1,
            last_stoppage_resume_event_seq: 0,
            reviewable_ring_overflow_watermark_event_seq: 0,
            emitted_tick_event_cursor: 0,
            cursor: EngineCursor::ReadyForPreTick,
            game_phase: GamePhase::JumpBall,
            active_pending_ruling: None,
            pending_post_commit_timeout: None,
            pending_fiba_timeout_request: [false; 2],
            scramble_origin: None,
            deferred_def_3s_violation: None,
            deferred_flopping_tech: None,
            ft_series_queue: BoundedFtQueue::default(),
            inbound_context: None,
            jump_ball_context: Some(JumpBallContext {
                spot: JumpBallSpot::CenterCircle,
                jumpers: [4, 19],
                toss_timer_ds: 10,
                ball_tossed: false,
                ball_tapped: false,
                is_opening_tip: true,
            }),
            suspended_states: BoundedSuspendedStack::default(),
            pending_fiba_hcc_requests: [None, None],
            fiba_hcc_generation: [0, 0],
            recent_reviewable_events: BoundedReviewableEventRing::new(),
            dead_time_pending: None,
            end_reason: None,
            command_queue: BoundedCommandQueue::new(),
            pending_deadball_subs: BoundedSubQueue::new(),
            pending_deadball_timeouts: [None; 2],
            client_dedup_ring: [BoundedDedupWindow32::default(); 2],
            highest_client_request_id: [0; 2],
            active_play_id: [home_init_play, away_init_play],
            pending_next_play_id: [None, None],
            play_phase_idx: [0, 0],
            play_phase_elapsed_ds: [0, 0],
            play_mirrored: [false, false],
            slot_bindings: [RoleBindings::identity(), RoleBindings::identity()],
            defense_plans: [
                TeamDefensePlan::new(init_spec.team_defense_gameplan_id(0)),
                TeamDefensePlan::new(init_spec.team_defense_gameplan_id(1)),
            ],
            active_pace: [
                init_spec.home_team.tactics.pace,
                init_spec.away_team.tactics.pace,
            ],
            full_court_press: [false, false],
            active_drive_corridor: 0,
            play_screen_contact_ds: [0, 0],
            transition_window_ds: [0, 0],
            transition_lanes: None,
            shot_lifecycle: ShotLifecycleState::default(),
            offball_spacing_hysteresis: None,
            screen_read_persistence: None,
            shot_sub_stage: 0,
            shot_stage_ticks: 0,
            shot_gc_expired_pending: false,
            scramble_ticks: 0,
            inbound_sub_stage: 0,
            inbound_stage_ticks: 0,
            inbound_pass_start_m: [0.0, 0.0, 0.0],
            inbound_pass_target_m: [0.0, 0.0, 0.0],
            ft_sub_stage: 0,
            ft_stage_ticks: 0,
            ft_pending_made: false,
            timeout_sub_stage: 0,
            timeout_stage_ticks: 0,
            tip_flight_ticks: 0,
            ball_fx_flags: 0,
            ball_fx_timer_ds: 0,
            slot_contact_timer_ds: [0; 10],
            oob_spot_xy: [0.0, 0.0],
            oob_is_endline: false,
            last_timeout_tick: [0, 0],
            scoring_run_pts: [0, 0],
            screen_ready_ticks: [0, 0],
            active_drive_target_xy: [0.0, 0.0],
            pnr_read_branch: [0, 0],
            xout_rotator_slot: [None, None],
            xout_timer_ds: [0, 0],
            players,
            ball: BallRuntimeState {
                position_m: [0.0, 0.0, 2.5],
                velocity_m_s: [0.0, 0.0, 0.0],
                ball_state: BallState::Dead,
                owner_slot: None,
                last_touched_by_slot: None,
                last_team_control_side: None,
                shot_ctx: None,
                pass_ctx: None,
                live_ball_03s_restricted: false,
                rim_touched_this_shot: false,
                backboard_contact_this_shot: BackboardContact::None,
                passes_over_backboard_top_plane: false,
                last_passer_roster_idx: None,
                last_pass_completed_tick: 0,
                pending_release: None,
            },
            team_states: [
                TeamRuntimeState {
                    timeouts_remaining: initial_timeouts,
                    challenges_remaining: init_spec.ruleset.challenges.max_base,
                    active_lineup_slots: active_lineups[0],
                    ..TeamRuntimeState::default()
                },
                TeamRuntimeState {
                    timeouts_remaining: initial_timeouts,
                    challenges_remaining: init_spec.ruleset.challenges.max_base,
                    active_lineup_slots: active_lineups[1],
                    ..TeamRuntimeState::default()
                },
            ],
        };

        let mut engine = Self {
            state,
            init_spec_sha256: crate::sha256_bytes(&spec_bytes),
            policies,
            first_policy_rejection,
            intent: EngineIntentState::initial(),
            pending_policy_switches: Vec::new(),
            next_policy_switch_sequence: 1,
            policy_binding_audit: Vec::new(),
            policy_control_boundary: false,
            policy_last_control_side: None,
            seed: init_spec.seed,
            philox_key,
            canonical_team_ids,
            intentional_foul_policy: init_spec.intentional_foul_policy,
            state_hash_mode: init_spec.state_hash_mode,
            config_hashes: init_spec.config_hashes.clone(),
            ruleset: init_spec.ruleset.clone(),
            tunables: init_spec.tunables.clone(),
            tactical_catalog: init_spec.tactical_catalog.clone(),
            defenses: DefensePlaybooks::new(init_spec.defenses.clone()),
            shot_kinematics: init_spec.shot_kinematics,
            badges: init_spec.badges.clone(),
            teams: [init_spec.home_team.clone(), init_spec.away_team.clone()],
            geom,
            prev_rolling_hash: [0u8; 32],
            current_tick_events: BoundedTickEventBuf::new(),
            last_hashes: ([0u8; 32], [0u8; 32], [0u8; 32]),
            last_public_frame: PublicFrameV1::default(),
            last_debug_frame: DebugOverlayFrameV1::default(),
            pending_audit: AuditGroundTruthRecord {
                // A single offensive decision can emit at most one shot and one PnR
                // audit sample in a tick. Warm these hot-path channels before stepping.
                shots: Vec::with_capacity(1),
                pnr_events: Vec::with_capacity(1),
                ..AuditGroundTruthRecord::default()
            },
            debug_ccd_hooks: CcdDebugHooks::default(),
            debug_referee_override: None,
            transient_target_xy: [(f64::NAN, f64::NAN); 10],
            transient_epv_centi: [0; 10],
            transient_debug_flags: [0; 10],
            transient_contact_closing_m_s: [0.0; 10],
            transient_tick_start_vel: [[0.0; 3]; 30],
            transient_tick_start_vel_valid: false,
            transient_tick_contact_impulse_ns: [0.0; 10],
            transient_airborne_tick_mask: 0,
            transient_def_rule_idx: 0xFFFF,
            body_screen_contacts: [0; 10],
            moving_screen_attempt: [false; 10],
            screen_used_this_tick: false,
            pending_shot_off_screen: None,
            screen_observations: [None; 5],
            player_harnesses: [PlayerHarness::default(); 10],
            coach_intents: [CoachIntent::default(); 2],
            action_ledgers: [crate::ActionEfficiencyLedger::default(); 2],
            persistent_hold_semantics: true,
            decision_router: crate::decision::DecisionRouter::default(),
            referee_profile: crate::decision::RefereeProfile::default(),
            play_chain_states: [crate::engine::l3_cognition::PlayChainState::default(); 2],
            chain_events: Vec::new(),
            decision_tape: Vec::new(),
            diagnostic_probe: None,
            lock_lineups: false,
            state_hash_scratch: Vec::with_capacity(16_384),
            event_wire_scratch: Vec::with_capacity(4_096),
        };

        let opening_jumpers = engine.policy_jumpers(
            [4, 19],
            execution_hooks::SetPieceSelectionReason::OpeningTip,
        );
        if let Some(context) = &mut engine.state.jump_ball_context {
            context.jumpers = opening_jumpers;
        }
        engine.push_event(GameRecordEventPayload::PeriodStarted {
            quarter: 1,
            start_mode: 0,
            inbounding_side: 0xFF,
            inbound_spot: InboundSpot::BackcourtEndline as u8,
            arrow_side: 0xFF,
        });
        engine.refresh_coach_intents();
        engine.finalize_stage8_tick0(sink);
        Ok(engine)
    }

    /// 基于标准 5v5 `MatchInitSpecV2` 与 `LabScenarioSpec` 构建 Basketball Lab 1v1/2v2/3v3/5v5 零分叉沙箱引擎。
    ///
    /// 复用标准 5v5 初始化后将 `active_mask` 为 0 的槽位置为 `ROSTER_IDX_NONE`（坐标停放至场外、速度清零），
    /// 并应用自定义坐标、速度、朝向、球权与初始阶段，同时按 `lab.lock_lineups` 控制是否跳过自动换人。
    pub fn from_lab_scenario(
        base_spec: &MatchInitSpecV2,
        lab: &crate::lab::LabScenarioSpec,
        sink: &mut impl SimSink,
    ) -> Result<Self, String> {
        lab.validate()?;
        let mut null_sink = NullSimSink;
        let mut engine = Self::new(base_spec, &mut null_sink).map_err(|e| e.to_string())?;
        engine.lock_lineups = lab.lock_lineups;

        // 1. 按 active_mask 屏蔽非活跃槽位并停放至场外
        for team_idx in 0..2 {
            let mask = lab.active_mask[team_idx];
            for slot in 0..5 {
                if (mask & (1u8 << slot)) == 0 {
                    let r = engine.state.team_states[team_idx].active_lineup_slots[slot];
                    engine.state.team_states[team_idx].active_lineup_slots[slot] = ROSTER_IDX_NONE;
                    if r != ROSTER_IDX_NONE {
                        let p = &mut engine.state.players[usize::from(r)];
                        p.on_court_slot = None;
                        p.x_m = if team_idx == 0 {
                            -(engine.geom.half_length_m + 6.0)
                        } else {
                            engine.geom.half_length_m + 6.0
                        };
                        p.y_m = -(engine.geom.half_width_m + 4.0 + slot as f64);
                        p.z_m = 0.0;
                        p.vx_m_s = 0.0;
                        p.vy_m_s = 0.0;
                        p.vz_m_s = 0.0;
                        p.action_state = PlayerActionState::Idle;
                        p.action_timer_ds = 0;
                    }
                    engine.player_harnesses[team_idx * 5 + slot] = PlayerHarness::default();
                }
            }
        }

        // 2. 配置时间、球权与初始比赛阶段
        let poss_cmd = lab.possession_side.to_command_side();
        let off_idx = lab.possession_side.team_index();
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, off_idx);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        let gc_ds = lab
            .game_clock_ds
            .unwrap_or(engine.ruleset.clocks.quarter_sec * 10);
        let sc_ds = Some(
            lab.shot_clock_ds
                .unwrap_or(engine.ruleset.clocks.full_shot_clock_ds),
        );
        crate::rules::set_clocks_exact_ds(&mut engine.state, gc_ds, sc_ds);
        engine.state.jump_ball_context = None;
        engine.state.inbound_context = None;

        // 3. 应用活跃球员落位、速度、朝向与球权
        let mut ball_owner: Option<(usize, usize, u8)> = None;
        for pl in &lab.players {
            let t = pl.side.team_index();
            let s = usize::from(pl.slot);
            let r = engine.state.team_states[t].active_lineup_slots[s];
            if r == ROSTER_IDX_NONE {
                return Err(format!(
                    "placement references inactive slot {:?} {}",
                    pl.side, pl.slot
                ));
            }
            let facing = pl.yaw.unwrap_or_else(|| {
                if t == off_idx {
                    libm::atan2(rim_xy.1 - pl.y, rim_xy.0 - pl.x)
                } else {
                    libm::atan2(-pl.y, -pl.x)
                }
            });
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = pl.x;
            p.y_m = pl.y;
            p.z_m = 0.0;
            p.vx_m_s = pl.vx;
            p.vy_m_s = pl.vy;
            p.vz_m_s = 0.0;
            p.facing_rad = facing;
            p.oob_reentry_pending = false;
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
            p.feet_set_ticks = 4;
            if pl.has_ball {
                ball_owner = Some((t, s, r));
            }
        }

        match lab.phase {
            crate::lab::LabPhase::LivePlay => {
                engine.state.game_phase = GamePhase::LiveBall;
                engine.state.possession_side = Some(poss_cmd);
                engine.state.ball.last_team_control_side = Some(poss_cmd);
                engine.state.game_clock_running = true;
                engine.state.shot_clock_running = sc_ds.is_some();
                engine.state.q1_game_clock_ever_started = true;
                engine.state.possession_id = 1;
                engine.state.possession_tick = 0;
                engine.state.transition_window_ds = [0, 0];
                engine.intent.play_status[off_idx] = crate::intent_state::PlayStatus::Completed;

                if ball_owner.is_none() && lab.ball_pos.is_none() {
                    let pos = engine.first_active_pos(off_idx);
                    let r = engine.first_active_roster(off_idx);
                    if r != ROSTER_IDX_NONE {
                        ball_owner = Some((off_idx, pos, r));
                    }
                }
                if let Some((bt, bs, br)) = ball_owner {
                    let global_slot = (bt * 5 + bs) as u8;
                    let (bx, by) = {
                        let bp = &mut engine.state.players[usize::from(br)];
                        bp.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
                        bp.dribbles_since_catch = 0;
                        bp.dribble_cycle_ds = 0;
                        bp.dribble_hand = 0;
                        bp.dribble_switch_ticks = 0;
                        (bp.x_m, bp.y_m)
                    };
                    engine.state.ball.owner_slot = Some(global_slot);
                    engine.state.ball.last_touched_by_slot = Some(global_slot);
                    engine.state.ball.ball_state = BallState::Held;
                    engine.state.ball.position_m = lab.ball_pos.unwrap_or([bx, by, 1.15]);
                    engine.state.ball.velocity_m_s = lab.ball_vel.unwrap_or([0.0, 0.0, 0.0]);
                    engine.state.ball_in_frontcourt =
                        engine.state.ball.position_m[0] * attack_dir >= 0.0;
                } else if let Some(bpos) = lab.ball_pos {
                    engine.state.ball.owner_slot = None;
                    engine.state.ball.ball_state = BallState::Loose;
                    engine.state.ball.position_m = bpos;
                    engine.state.ball.velocity_m_s = lab.ball_vel.unwrap_or([0.0, 0.0, 0.0]);
                    engine.state.ball_in_frontcourt = bpos[0] * attack_dir >= 0.0;
                }
            }
            crate::lab::LabPhase::JumpBall => {
                engine.state.game_phase = GamePhase::JumpBall;
                engine.state.possession_side = None;
                engine.state.game_clock_running = false;
                engine.state.shot_clock_running = false;
                let jumpers = [engine.last_active_roster(0), engine.last_active_roster(1)];
                engine.state.jump_ball_context = Some(JumpBallContext {
                    spot: JumpBallSpot::CenterCircle,
                    jumpers,
                    toss_timer_ds: 10,
                    ball_tossed: false,
                    ball_tapped: false,
                    is_opening_tip: true,
                });
                engine.state.ball.ball_state = BallState::Dead;
                engine.state.ball.owner_slot = None;
                engine.state.ball.position_m = lab.ball_pos.unwrap_or([0.0, 0.0, 2.5]);
                engine.state.ball.velocity_m_s = lab.ball_vel.unwrap_or([0.0, 0.0, 0.0]);
            }
            crate::lab::LabPhase::InboundSetup => {
                engine.state.game_phase = GamePhase::InboundSetup;
                engine.state.possession_side = Some(poss_cmd);
                engine.state.game_clock_running = false;
                engine.state.shot_clock_running = false;
                engine.state.q1_game_clock_ever_started = true;
                engine.state.inbound_context = Some(InboundContext {
                    side: poss_cmd,
                    spot: InboundSpot::FrontcourtSideline28ft,
                    sideline_side: CourtSideLine::OppositeTableSide,
                    allow_endline_run: false,
                    stop_clock_until_touch: true,
                    inbound_ball_at_disposal: false,
                    inbound_touched_court_player: false,
                    inbound_5s_timer_ds: 0,
                    original_spot: InboundSpot::FrontcourtSideline28ft,
                    pending_shot_clock_ds: sc_ds,
                    is_period_start_arrow_inbound: false,
                    allow_both_sides_advance: false,
                    post_made_fg: false,
                    post_made_last_ft: false,
                });
                engine.state.ball.ball_state = BallState::Dead;
                engine.state.ball.owner_slot = None;
                if let Some(bpos) = lab.ball_pos {
                    engine.state.ball.position_m = bpos;
                }
                if let Some(bvel) = lab.ball_vel {
                    engine.state.ball.velocity_m_s = bvel;
                }
            }
        }

        // 4. 刷新对位、教练先验、认知外壳与 tick 0 帧输出
        engine.assign_team_matchups_for_defense(0);
        engine.assign_team_matchups_for_defense(1);
        engine.refresh_coach_intents();
        engine.reset_harnesses_for_new_possession();

        engine.state.sim_tick = 0;
        engine.prev_rolling_hash = [0u8; 32];
        engine.state.next_event_seq = 1;
        engine.state.emitted_tick_event_cursor = 0;
        engine.current_tick_events.clear();
        engine.push_event(GameRecordEventPayload::PeriodStarted {
            quarter: engine.state.quarter,
            start_mode: 0,
            inbounding_side: 0xFF,
            inbound_spot: InboundSpot::BackcourtEndline as u8,
            arrow_side: 0xFF,
        });
        engine.finalize_stage8_tick0(sink);
        Ok(engine)
    }

    pub(in crate::engine) fn policy_lineup_selection<
        P: execution_hooks::DecisionPoint<
            Observation = execution_hooks::SetPieceSelectionObservation,
            Output = u8,
        >,
    >(
        &mut self,
        team_idx: usize,
        fallback: u8,
        reason: execution_hooks::SetPieceSelectionReason,
    ) -> u8 {
        let team = self.team_policy_observation(team_idx);
        let observation = execution_hooks::SetPieceSelectionObservation { team, reason };
        let policy = self.policies.at::<P>(team.side);
        let mut legal = [ROSTER_IDX_NONE; 5];
        let mut len = 0;
        for r in self.state.team_states[team_idx].active_lineup_slots {
            if r != ROSTER_IDX_NONE
                && !crate::rotation::is_mandatory_out(&self.state.players[usize::from(r)])
            {
                legal[len] = r;
                len += 1;
            }
        }
        let legal = &legal[..len];
        let proposal = execution_hooks::decide_without_rng(
            policy,
            &observation,
            legal,
            &fallback,
            |value| Some(*value),
            |value| legal.contains(value) || *value == fallback,
        );
        self.accept_policy::<P>(team_idx, proposal)
            .or_else(|| {
                (!legal.contains(&fallback))
                    .then(|| legal.first().copied())
                    .flatten()
            })
            .unwrap_or(fallback)
    }

    pub(in crate::engine) fn policy_jumpers(
        &mut self,
        defaults: [u8; 2],
        reason: execution_hooks::SetPieceSelectionReason,
    ) -> [u8; 2] {
        core::array::from_fn(|team| {
            self.policy_lineup_selection::<execution_hooks::Jumper>(team, defaults[team], reason)
        })
    }

    /// Capture the current engine state as a revision 2 checkpoint.
    pub fn capture_checkpoint_snapshot(&self) -> EngineCheckpointSnapshotV2 {
        EngineCheckpointSnapshotV2 {
            state: self.state.clone(),
            prev_rolling_hash: self.prev_rolling_hash,
            current_tick_events: self.current_tick_events.to_vec(),
            intent: Some(self.intent.clone()),
            player_harnesses: Some(self.player_harnesses),
            coach_intents: Some(self.coach_intents),
            action_ledgers: Some(self.action_ledgers),
        }
    }

    /// Restore an engine from a checkpoint.
    ///
    /// Accepts a revision 1 (pre-V2) or revision 2 checkpoint. Use
    /// `EngineCheckpointSnapshotV2::decode_compat` to decode bytes of either
    /// revision before calling this.
    pub fn from_checkpoint_snapshot(
        init_spec: &MatchInitSpecV2,
        snapshot: EngineCheckpointSnapshotV2,
        sink: &mut impl SimSink,
    ) -> Result<Self, EngineInitError> {
        let mut null_sink = NullSimSink;
        let mut engine = Self::new(init_spec, &mut null_sink)?;
        engine.state = snapshot.state;
        engine.prev_rolling_hash = snapshot.prev_rolling_hash;
        engine.current_tick_events = BoundedTickEventBuf::from_vec(snapshot.current_tick_events);
        // Historical snapshots carry no `INT1` tail: continue with the same
        // commitments a fresh engine starts from, exactly as before.
        engine.intent = snapshot.intent.unwrap_or_else(EngineIntentState::initial);
        if let Some(harnesses) = snapshot.player_harnesses {
            engine.player_harnesses = harnesses;
        }
        if let Some(ledgers) = snapshot.action_ledgers {
            engine.action_ledgers = ledgers;
        }
        if let Some(coaches) = snapshot.coach_intents {
            engine.coach_intents = coaches;
        } else {
            engine.refresh_coach_intents();
        }
        // Zero re-emission of [..emitted_tick_event_cursor]
        let (pub_frame, dbg_frame) = engine.build_frames(engine.state.sim_tick);
        engine.last_public_frame = pub_frame;
        engine.last_debug_frame = dbg_frame;
        let _ = sink;
        Ok(engine)
    }

    pub fn active_challenge_window_snapshot(&self) -> Option<ChallengeWindowSnapshotV1> {
        let r = self.state.active_pending_ruling.as_ref()?;
        Some(ChallengeWindowSnapshotV1 {
            ruling_id: r.ruling_id,
            whistle_tick: r.whistle_tick,
            window_open_tick: r.window_open_tick,
            window_epoch: r.window_epoch,
            request_seq: r.request_seq,
            initial_rule_code: r.perceived_call.rule_code as u16,
            window_state: r.window_state.tag(),
            window_kind_tag: r.window_kind.window_kind_tag(),
            eligible_sides_mask: r.eligible_sides.0,
            grant_requester_side: r.window_state.requester().map_or(0xFF, |s| s as u8),
        })
    }

    /// Compatibility read of transition lane targets (L3 cognition drives emergent transition lanes).
    pub fn transition_lane_targets(&self, _off_idx: usize) -> [(f64, f64); 5] {
        [(0.0, 0.0); 5]
    }

    /// Read-only inspection of the live offense: publicly observable screens
    /// currently being set via L3 cognition.
    pub fn offense_inspection(&self) -> OffenseInspection {
        let off_idx = self
            .state
            .possession_side
            .and_then(|side| side.team_index())
            .unwrap_or(0);
        let mut screens = [OffBallScreen {
            screener_pos: 0,
            cutter_pos: 0,
            screener_xy: (0.0, 0.0),
        }; MAX_CONCURRENT_OFFBALL_SCREENS];
        let mut screen_count = 0usize;
        let mut ball_screen = None;
        let handler_slot = self.state.ball.owner_slot;
        for screener_pos in 0..5 {
            let roster = self.state.team_states[off_idx].active_lineup_slots[screener_pos];
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let global_slot = off_idx * 5 + screener_pos;
            let intent = self.player_harnesses[global_slot].intent;
            if intent.kind != crate::engine::l3_cognition::harness::IntentKind::SetScreen {
                continue;
            }
            let p = &self.state.players[usize::from(roster)];
            let xy = (p.x_m, p.y_m);
            let target_slot = intent.target_slot;
            if target_slot >= 10 {
                continue;
            }
            let cutter_pos = usize::from(target_slot) % 5;
            if handler_slot == Some(target_slot) {
                if ball_screen.is_none() {
                    ball_screen = Some((screener_pos, cutter_pos, xy));
                }
            } else if screen_count < MAX_CONCURRENT_OFFBALL_SCREENS {
                screens[screen_count] = OffBallScreen {
                    screener_pos,
                    cutter_pos,
                    screener_xy: xy,
                };
                screen_count += 1;
            }
        }
        OffenseInspection {
            has_graph: false,
            node_id: 0,
            ball_screen,
            offball_screens: screens,
            offball_screen_count: screen_count,
            transition_lanes: self.transition_lane_targets(off_idx),
        }
    }
}
