//! L3 — 全新统一球员认知引擎（Emergence v2 全量重构）。
//!
//! 架构范式：`球员 = PlayerHarness（有状态外壳）+ DecisionPolicy（默认 0-alloc 效用快路径，可选 DecisionRouter 外部钩子）`。
//! 每拍驱动全部 10 名球员运行单一流水线：`Perception → Affordance → Policy → Motor`。

pub mod advantage;
pub mod affordance;
pub mod chain_physics;
pub mod defensive_shell;
pub mod floor_spacing;
pub mod harness;
pub mod motor;
pub mod perception;
pub mod play_chain;
pub mod policy;

use crate::engine::SimulationEngine;

pub use chain_physics::BlockReason;
pub use play_chain::{ChainTransitionEvent, LinkStatus, PlayChainState};
pub use harness::{
    abort_flags, ActiveIntent, BallBelief, BeliefSlot, GameMemory, IntentKind, MotorCommand,
    PlayerHarness, PublicCue, SpeedMode, WorldBelief, PLAYER_HARNESS_TAG,
};

impl SimulationEngine {
    /// 全新 L3 认知引擎唯一主入口（每 live tick 调用）：
    /// 驱动全部 10 名场上球员执行 `Perception → Affordance → Policy → Motor`。
    /// 全程固定顺序 `0..10`、0 堆分配、确定性。
    pub(in crate::engine) fn step_l3_cognition(&mut self, off_idx: usize, def_idx: usize) {
        // Stage 1: 有限视野更新全部 10 名球员的 WorldBelief 与公开 GameMemory
        self.update_all_player_beliefs();

        // Stage 1.5: 触发基于最新 WorldBelief 的局部事件上升沿中断（ARRIVED_TARGET 与 DEFENDER_OPENED_LANE）
        for slot in 0..10 {
            let h = &self.player_harnesses[slot];
            if !h.intent.action_engaged
                && h.intent.elapsed_ticks >= 1
                && h.belief.actors[slot].active
            {
                let my_xy = h.belief.actors[slot].pos_xy;
                let txy = h.intent.target_xy;
                let dist = libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]);
                if h.intent.kind.is_movement_target_intent() {
                    if dist <= 0.45 {
                        self.player_harnesses[slot].intent.action_engaged = true;
                        // 上升沿首次抵达目标点：严格通过 abort_mask 门控触发 ARRIVED_TARGET
                        self.interrupt_harness_slot_on_world_event(
                            slot,
                            abort_flags::ARRIVED_TARGET,
                        );
                    }
                } else if h.intent.kind == IntentKind::SetScreen
                    && (dist <= 0.65
                        || h.belief.actors[slot].action_cue
                            == crate::enums::PlayerActionState::SetScreen as u8)
                {
                    // 掩护人落位设掩护：标记 action_engaged = true（不触发 ARRIVED_TARGET 中止，而是持续稳住掩护）
                    self.player_harnesses[slot].intent.action_engaged = true;
                }
            }
        }
        let active_handler_slot = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx);
        for slot in 0..10 {
            if Some(slot) != active_handler_slot {
                self.player_harnesses[slot].lane_was_open = true;
            }
        }
        if let Some(h_slot) = active_handler_slot {
            let belief = self.player_harnesses[h_slot].belief;
            if belief.actors[h_slot].active {
                let h_xy = belief.actors[h_slot].pos_xy;
                let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
                let rim_xy = self.geom.rim_xy(attack_dir);
                let to_rim_x = rim_xy.0 - h_xy[0];
                let to_rim_y = rim_xy.1 - h_xy[1];
                let to_rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.2);
                let ux = to_rim_x / to_rim_len;
                let uy = to_rim_y / to_rim_len;

                let mut nearest_d = f64::INFINITY;
                let mut nearest_xy = [0.0, 0.0];
                let mut nearest_cue = 0u8;
                for d_pos in 0..5 {
                    let d_slot = def_idx * 5 + d_pos;
                    if belief.actors[d_slot].active {
                        let dxy = belief.actors[d_slot].pos_xy;
                        let d = libm::hypot(dxy[0] - h_xy[0], dxy[1] - h_xy[1]);
                        if d < nearest_d {
                            nearest_d = d;
                            nearest_xy = dxy;
                            nearest_cue = belief.actors[d_slot].action_cue;
                        }
                    }
                }
                let def_navigating_screen =
                    nearest_cue == crate::enums::PlayerActionState::NavScreen as u8;
                let lane_align = if nearest_d.is_finite() && nearest_d > 0.05 {
                    ((nearest_xy[0] - h_xy[0]) * ux + (nearest_xy[1] - h_xy[1]) * uy) / nearest_d
                } else {
                    1.0
                };
                let lane_open_now = !nearest_d.is_finite()
                    || def_navigating_screen
                    || nearest_d > 1.85
                    || lane_align < 0.25;
                let was_open = self.player_harnesses[h_slot].lane_was_open;
                self.player_harnesses[h_slot].lane_was_open = lane_open_now;
                if lane_open_now && !was_open {
                    self.interrupt_harness_slot_on_world_event(
                        h_slot,
                        abort_flags::DEFENDER_OPENED_LANE,
                    );
                }
            }
        }

        // Stage 1.6 (M11): 空间不变量守卫 — 非掩护无球进攻人处于 HoldSpace 时若队友/持球人侵入安全间距，立即触发 SPACE_COMPROMISED 中断
        for pos in 0..5 {
            let slot = off_idx * 5 + pos;
            if Some(slot) == active_handler_slot {
                continue;
            }
            let h = &self.player_harnesses[slot];
            if h.intent.kind != IntentKind::HoldSpace
                || h.intent.elapsed_ticks < 1
                || !h.belief.actors[slot].active
                || (h.intent.abort_mask & abort_flags::SPACE_COMPROMISED) == 0
            {
                continue;
            }
            let my_xy = h.belief.actors[slot].pos_xy;
            let mut compromised = false;
            for t_pos in 0..5 {
                let t_slot = off_idx * 5 + t_pos;
                if t_slot == slot || !h.belief.actors[t_slot].active {
                    continue;
                }
                let txy = h.belief.actors[t_slot].pos_xy;
                let d = libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]);
                let thresh = if Some(t_slot) == active_handler_slot {
                    floor_spacing::HANDLER_SPACE_COMPROMISED_M
                } else {
                    floor_spacing::MATE_SPACE_COMPROMISED_M
                };
                if d < thresh {
                    compromised = true;
                    break;
                }
            }
            if compromised {
                self.interrupt_harness_slot_on_world_event(slot, abort_flags::SPACE_COMPROMISED);
            }
        }

        // Stage 1.75: 基于公开 WorldBelief 与物理事件推进编译动作的 ActionStep。
        self.step_tactical_action(off_idx);

        // Stage 2 & 3: 逐槽位提取真实篮球机会（Affordance）并经统一策略层裁决 ActiveIntent
        for slot in 0..10 {
            self.decide_player_intent(slot, off_idx, def_idx);
        }

        // 写入只读防守遥测标志（bit 3: LowMan / HelpRim 护筐协防激活，供 G3 I-07 审计使用）
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let h = &self.player_harnesses[d_slot];
            let is_lowman = defensive_shell::ShellRole::from_u8(h.prev_shell_role)
                == Some(defensive_shell::ShellRole::LowMan);
            let is_helping_rim = h.intent.kind == IntentKind::HelpRim;
            if is_lowman || is_helping_rim {
                self.transient_debug_flags[d_slot] |= 1 << 3;
            }
        }

        // Stage 4: 将全部 10 名球员唯一的 ActiveIntent 转译为单一 MotorCommand（供 L1 运动学消费）
        self.translate_all_intents_to_motor(off_idx, def_idx);
    }

    /// 新回合开始时重置场上 10 名球员的瞬态意图与运动指令（保留跨回合 `GameMemory`）。
    pub(in crate::engine) fn reset_harnesses_for_new_possession(&mut self) {
        let poss_id = self.state.possession_id;
        let tick = self.state.sim_tick;
        let nav_bounds = self.geom.inbounds_nav_bounds_xy(
            crate::engine::l1_physics::feasibility::NAV_MARGIN_X_M,
            crate::engine::l1_physics::feasibility::NAV_MARGIN_Y_M,
        );
        for slot in 0..10 {
            let team_idx = slot / 5;
            let roster = self.state.team_states[team_idx].active_lineup_slots[slot % 5];
            let (cur_xy, cur_vel) = if roster != crate::enums::ROSTER_IDX_NONE {
                let p = &self.state.players[usize::from(roster)];
                ([p.x_m, p.y_m], [p.vx_m_s, p.vy_m_s])
            } else {
                ([0.0, 0.0], [0.0, 0.0])
            };
            let (tx, ty) =
                nav_bounds.clamp(cur_xy[0] + cur_vel[0] * 0.25, cur_xy[1] + cur_vel[1] * 0.25);
            let h = &mut self.player_harnesses[slot];
            h.reset_for_new_possession(poss_id, tick);
            // 物理连续性：新回合瞬态过渡保持当前位置+惯性外推，消除目标清零到 (0,0) 导致的单帧刹停与跨场跳变
            h.intent.target_xy = [tx, ty];
        }
    }
}

#[cfg(test)]
mod wave2_tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::enums::{BallState, CommandSide, DribbleStatus, GamePhase, PlayerActionState};
    use crate::events::GameRecordEventPayload;
    use crate::model::NullSimSink;
    use crate::state::{CourtSlot, PassFlightContext};

    pub(super) fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine
    }

    #[test]
    fn test_wave2_pass_flight_updates_belief_and_triggers_rotate_closeout() {
        let mut engine = make_live_engine(42);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // 布局：传球人 0 在弧顶传给右侧底角空位队友 1；防守人 6（away pos 1）距落点 2.5m 且初始处于长期锁定状态
        let off_coords = [
            (5.5, 0.0),
            (11.0, 5.2),
            (6.0, -4.5),
            (8.5, -2.5),
            (9.5, 1.0),
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        let def_coords = [
            (6.5, 0.0),
            (9.2, 3.6), // away pos 1 (slot 6): 距传球外推落点 < 5.5m
            (7.0, -4.0),
            (9.2, -2.2),
            (10.0, 0.8),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }

        // 建立传球飞行状态（无持球人）
        engine.state.sim_tick = 10;
        engine.state.ball.ball_state = BallState::PassFlight;
        engine.state.ball.owner_slot = None;
        engine.state.ball.last_touched_by_slot = Some(0);
        engine.state.ball.position_m = [6.42, 0.87, 1.4];
        engine.state.ball.velocity_m_s = [7.0, 6.4, 0.2];
        engine.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: CourtSlot::from_team_pos(0, 0).unwrap(),
            target_slot: CourtSlot::from_team_pos(0, 1).unwrap(),
            pass_kind: crate::physics::pass::CHEST,
            is_extra_pass: false,
            ticks_elapsed: 1,
            total_flight_ticks: 6,
            start_pos_m: [5.5, 0.0, 1.35],
            target_pos_m: [11.0, 5.2, 1.30],
            intercepted_by: None,
            will_bobble: false,
        });

        // 预设防守人 slot 6 的意图与唤醒订阅
        engine.player_harnesses[6].intent = ActiveIntent {
            kind: IntentKind::HelpRim,
            target_slot: 0xFF,
            target_xy: [10.0, 1.0],
            start_tick: 10,
            commit_ticks: 8,
            elapsed_ticks: 0,
            abort_mask: abort_flags::PASS_IN_FLIGHT | abort_flags::POSSESSION_CHANGED,
            utility: 0.5,
            action_engaged: false,
        };
        engine.player_harnesses[6].next_decision_tick = 30;
        engine.interrupt_harnesses_on_world_event(abort_flags::PASS_IN_FLIGHT);
        assert_eq!(engine.player_harnesses[6].next_decision_tick, 10);
        assert_eq!(engine.player_harnesses[6].intent.commit_ticks, 0);

        let mut sink = NullSimSink;
        let _ = engine.step(&mut sink);

        // 1) 全员 10 人在 PassFlight 期间都刷新了 WorldBelief（step 内部在 tick=10 更新信念，末尾递增 sim_tick 至 11）
        for slot in 0..10 {
            assert_eq!(
                engine.player_harnesses[slot].belief.last_update_tick, 10,
                "slot {slot} belief must update during PassFlight"
            );
            assert!(
                engine.player_harnesses[slot].belief.ball.in_flight,
                "slot {slot} must perceive ball.in_flight during PassFlight"
            );
        }
        // 2) 距外推落点最近的防守人 slot 6 自主触发 RotateCloseout 且输出有效 MotorCommand
        assert_eq!(
            engine.player_harnesses[6].intent.kind,
            IntentKind::RotateCloseout,
            "nearby defender must trigger RotateCloseout during PassFlight"
        );
        assert!(engine.player_harnesses[6].motor.active);
    }

    #[test]
    fn test_wave2_screen_contact_wakes_subscribed_harnesses_and_applies_recovery() {
        let mut engine = make_live_engine(77);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // 构造真实有球掩护上升沿接触，并预置 CCD 已写入的 contact_recovery_ticks = 2
        let handler = &mut engine.state.players[usize::from(h[0])];
        handler.x_m = 6.7;
        handler.y_m = -0.8;
        let setter = &mut engine.state.players[usize::from(h[1])];
        setter.x_m = 7.0;
        setter.y_m = 0.0;
        setter.facing_rad = 0.0;
        setter.action_state = PlayerActionState::SetScreen;
        let defender = &mut engine.state.players[usize::from(a[0])];
        defender.x_m = 6.55;
        defender.y_m = 0.0;
        defender.vx_m_s = 2.5;
        defender.vy_m_s = 0.0;
        defender.action_state = PlayerActionState::DefSlide;
        defender.contact_recovery_ticks = 2; // 模拟 run_ccd_on_actors 先置 >= 2

        for &r in &a[1..] {
            engine.state.players[usize::from(r)].x_m = 12.0;
            engine.state.players[usize::from(r)].y_m = 5.5;
        }
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.sim_tick = 25;
        engine.state.play_screen_contact_ds[0] = 0;

        // 防守人 slot 5 处于 GuardBall（订阅 SCREEN_CONTACT）并处于 commit 锁定态
        engine.player_harnesses[5].intent = ActiveIntent {
            kind: IntentKind::GuardBall,
            target_slot: 0,
            target_xy: [6.7, -0.8],
            start_tick: 25,
            commit_ticks: 6,
            elapsed_ticks: 0,
            abort_mask: abort_flags::SCREEN_CONTACT | abort_flags::POSSESSION_CHANGED,
            utility: 0.9,
            action_engaged: false,
        };
        engine.player_harnesses[5].next_decision_tick = 40;

        let pre_off: [(f64, f64); 5] = core::array::from_fn(|i| {
            let p = &engine.state.players[usize::from(h[i])];
            (p.x_m, p.y_m)
        });
        let pre_def: [(f64, f64); 5] = core::array::from_fn(|i| {
            let p = &engine.state.players[usize::from(a[i])];
            (p.x_m, p.y_m)
        });
        engine.observe_screen_tick(0, Some((1, 0)), &[], &[(1, 5)], &pre_off, &pre_def);

        // 1) SCREEN_CONTACT 事件位必须真实唤醒订阅该事件位的 PlayerHarness
        assert_eq!(
            engine.player_harnesses[5].next_decision_tick, 25,
            "SCREEN_CONTACT must wake subscribed defender harness"
        );
        assert_eq!(engine.player_harnesses[5].intent.commit_ticks, 0);
        // 2) 掩护角度恢复惩罚不再被 CCD 预置的 contact_recovery_ticks=2 遮蔽
        assert!(
            engine.state.players[usize::from(a[0])].contact_recovery_ticks >= 3,
            "screen angle_quality recovery penalty must override CCD baseline >= 2"
        );
    }

    #[test]
    fn test_wave2_live_onball_steal_triggers_on_tight_pressure() {
        let mut engine = make_live_engine(123);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // 增强防守人抢断属性与赌博倾向，降低持球人护球属性，制造真实高强度紧逼对抗场景
        let def_rank = usize::from(a[0]) % 15;
        let off_rank = usize::from(h[0]) % 15;
        engine.teams[1].players[def_rank].attributes[hoops_spec::AttrIdx::Steal] = 95;
        engine.teams[1].players[def_rank].attributes[hoops_spec::AttrIdx::PerimeterDefense] = 92;
        engine.teams[1].players[def_rank].tendencies.gamble_steal = 0.95;
        engine.teams[0].players[off_rank].attributes[hoops_spec::AttrIdx::BallHandle] = 45;
        engine.teams[0].players[off_rank].attributes[hoops_spec::AttrIdx::Strength] = 45;

        let mut steal_triggered = false;
        for t in 1..=260u32 {
            engine.state.sim_tick = t;
            engine.state.possession_tick = t as u16;
            engine.state.game_phase = GamePhase::LiveBall;
            engine.state.possession_side = Some(CommandSide::Home);
            engine.state.ball.ball_state = BallState::Dribble;
            engine.state.ball.owner_slot = Some(0);
            engine.clear_pending_shot();
            engine.state.rng_sample_counters.0.fill([0; 9]);
            engine.current_tick_events.clear();

            {
                let hp = &mut engine.state.players[usize::from(h[0])];
                hp.x_m = 6.0;
                hp.y_m = 0.0;
                hp.z_m = 0.0;
                hp.action_state = PlayerActionState::Drive;
                hp.shot_windup_ticks = 0;
                hp.footwork.dribble_status = DribbleStatus::Gathered;
            }
            {
                let dp = &mut engine.state.players[usize::from(a[0])];
                dp.x_m = 6.58;
                dp.y_m = 0.0;
                dp.z_m = 0.0;
                dp.facing_rad = core::f64::consts::PI; // 正面对持球人
                dp.contact_recovery_ticks = 0;
            }
            // 同时安排第二名协防人形成夹击暴露
            {
                let dp2 = &mut engine.state.players[usize::from(a[1])];
                dp2.x_m = 6.4;
                dp2.y_m = 1.1;
                dp2.z_m = 0.0;
                dp2.contact_recovery_ticks = 0;
            }

            let triggered = engine
                .evaluate_live_onball_steal_and_reach(0, 1, h[0], 6.0, 0.0)
                .expect("steal evaluation must respect RNG budget");
            if triggered
                && engine.current_tick_events.as_slice().iter().any(|ev| {
                    matches!(
                        ev.payload,
                        GameRecordEventPayload::TurnoverCommitted {
                            is_live_steal: 1,
                            ..
                        }
                    )
                })
            {
                assert_eq!(engine.state.possession_side, Some(CommandSide::Away));
                assert_eq!(engine.state.ball.owner_slot, Some(5));
                steal_triggered = true;
                break;
            }
        }
        assert!(
            steal_triggered,
            "live on-ball steal (award_live_steal) must trigger under tight double-team pressure"
        );
    }

    #[test]
    fn test_wave2_switch_assign_bidirectional_sync_and_close_contest_jump() {
        let mut engine = make_live_engine(88);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        engine.state.sim_tick = 30;

        // 预设攻防坐标并刷新一次 WorldBelief
        let off_pos = [
            (6.0, 0.0),
            (7.5, 2.0),
            (10.0, -4.0),
            (9.0, 4.0),
            (11.0, 0.0),
        ];
        let def_pos = [
            (6.6, 0.0),
            (8.0, 2.0),
            (10.5, -3.8),
            (9.5, 3.8),
            (11.2, 0.2),
        ];
        for i in 0..5 {
            engine.state.players[usize::from(h[i])].x_m = off_pos[i].0;
            engine.state.players[usize::from(h[i])].y_m = off_pos[i].1;
            engine.state.players[usize::from(a[i])].x_m = def_pos[i].0;
            engine.state.players[usize::from(a[i])].y_m = def_pos[i].1;
        }
        engine.update_all_player_beliefs();

        // Part A1 (pos_idx < other_def): away pos 0 换防去盯 home pos 1，被动方 pos 1 在后续迭代不得覆写已同步 motor
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];
        engine.player_harnesses[5].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 1, // away pos 0 换防去盯 home pos 1
            target_xy: [7.5, 2.0],
            start_tick: 30,
            commit_ticks: 3,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };
        engine.player_harnesses[6].intent = ActiveIntent {
            kind: IntentKind::GuardBall,
            target_slot: 1, // 被动方原意为驻守盯人，换防后不应在 slot=6 迭代中被旧意图覆写回 HoldGround/Closeout
            target_xy: [8.0, 2.0],
            start_tick: 28,
            commit_ticks: 6,
            elapsed_ticks: 1,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 0.9,
            action_engaged: false,
        };
        engine.player_harnesses[6].motor.action_override = Some(PlayerActionState::Closeout);
        engine.player_harnesses[6].next_decision_tick = 45;

        // Part A2 (pos_idx > other_def): away pos 4 换防去盯 home pos 3，被动方 pos 3 已在本拍先生成旧 motor
        engine.player_harnesses[8].intent = ActiveIntent {
            kind: IntentKind::GuardBall,
            target_slot: 3,
            target_xy: [9.5, 3.8],
            start_tick: 28,
            commit_ticks: 6,
            elapsed_ticks: 1,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 0.9,
            action_engaged: false,
        };
        engine.player_harnesses[8].motor.action_override = Some(PlayerActionState::Closeout);
        engine.player_harnesses[8].next_decision_tick = 45;
        engine.player_harnesses[9].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 3, // away pos 4 换防去盯 home pos 3
            target_xy: [9.0, 4.0],
            start_tick: 30,
            commit_ticks: 3,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };

        // Part B: ContestJump 允许贴身 < 0.95m 起跳，且不被 Closeout 覆写冲突
        engine.state.players[usize::from(h[2])].action_state = PlayerActionState::ShootJumper;
        engine.state.players[usize::from(a[2])].x_m = 10.45;
        engine.state.players[usize::from(a[2])].y_m = -3.75; // 距 h[2] (10.0, -4.0) 约 0.51m (< 0.95m)
        engine.state.players[usize::from(a[2])].z_m = 0.0;
        engine.state.players[usize::from(a[2])].vz_m_s = 0.0;
        engine.update_all_player_beliefs();
        engine.player_harnesses[7].intent = ActiveIntent {
            kind: IntentKind::ContestShot,
            target_slot: 2,
            target_xy: [10.2, -3.9],
            start_tick: 30,
            commit_ticks: 3,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED | abort_flags::SHOT_RELEASED,
            utility: 1.2,
            action_engaged: false,
        };

        engine.translate_all_intents_to_motor(0, 1);

        // 验证 SwitchAssign 原子双向同步（pos_idx < other_def 与 pos_idx > other_def 两种顺序完全对称）
        let m = engine.state.defense_plans[1].matchups();
        assert_eq!(m[0], 1, "def 0 must now guard off 1");
        assert_eq!(
            m[1], 0,
            "def 1 must now guard off 0 without same-tick ping-pong"
        );
        assert_eq!(m[4], 3, "def 4 must now guard off 3");
        assert_eq!(m[3], 4, "def 3 must now guard off 4");
        for (other_slot, expected_off_slot, expected_xy) in
            [(6usize, 0u8, [6.0, 0.0]), (8usize, 4u8, [11.0, 0.0])]
        {
            let oh = &engine.player_harnesses[other_slot];
            assert_eq!(
                oh.next_decision_tick, 30,
                "other_def slot {other_slot} must be woken immediately on switch"
            );
            assert_eq!(oh.intent.commit_ticks, 0);
            assert_eq!(
                oh.intent.target_slot, expected_off_slot,
                "other_def slot {other_slot} target_slot must sync atomically on the same tick"
            );
            assert!(
                libm::hypot(
                    oh.motor.target_xy[0] - expected_xy[0],
                    oh.motor.target_xy[1] - expected_xy[1]
                ) < 0.05,
                "other_def slot {other_slot} motor.target_xy must point to new matchup"
            );
            assert!(
                matches!(oh.motor.speed_mode, SpeedMode::Sprint | SpeedMode::DefSlide),
                "other_def slot {other_slot} must not remain in HoldGround after switch: {:?}",
                oh.motor.speed_mode
            );
            assert_ne!(
                oh.motor.action_override,
                Some(PlayerActionState::Closeout),
                "other_def slot {other_slot} stale Closeout action_override must be cleared"
            );
        }

        // 验证贴身 < 0.95m 起跳与 action_override 无冲突
        let contest_def = &engine.state.players[usize::from(a[2])];
        assert_eq!(contest_def.action_state, PlayerActionState::ContestJump);
        assert!(
            contest_def.vz_m_s > 2.0,
            "defender at 0.51m (< 0.95m) must be able to jump to contest"
        );
        assert_eq!(
            engine.player_harnesses[7].motor.action_override,
            Some(PlayerActionState::ContestJump),
            "ContestJump must not be overwritten by Closeout action_override"
        );
    }

    #[test]
    fn m59_drive_stall_aborts_to_live_dribble_hold_without_forced_gather() {
        let mut engine = make_live_engine(91);
        let h = engine.state.team_states[0].active_lineup_slots;
        let owner_r = h[0];
        engine.state.ball.owner_slot = Some(0);
        engine.state.players[usize::from(owner_r)].x_m = 5.0;
        engine.state.players[usize::from(owner_r)].y_m = 0.0;
        engine.state.players[usize::from(owner_r)].vx_m_s = 0.1;
        engine.state.players[usize::from(owner_r)].vy_m_s = 0.0;
        engine.state.players[usize::from(owner_r)]
            .footwork
            .dribble_status = crate::enums::DribbleStatus::Dribbling;
        engine.state.slot_contact_timer_ds[0] = 3;
        engine.player_harnesses[0].drive_stall_ticks = 4;
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Drive,
            target_slot: 5,
            target_xy: [11.0, 0.0],
            start_tick: 10,
            commit_ticks: 4,
            elapsed_ticks: 4,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };
        engine
            .commit_ball_handler_action(0, 1, 0, owner_r, 1.0)
            .unwrap();
        assert_eq!(
            engine.state.players[usize::from(owner_r)]
                .footwork
                .dribble_status,
            crate::enums::DribbleStatus::Dribbling,
            "stalled drive must NOT force dead-ball Gathered in motor"
        );
        assert_eq!(
            engine.player_harnesses[0].intent.kind,
            IntentKind::Hold,
            "stalled drive must abort cleanly to Hold for immediate L3 re-decision"
        );
        assert_eq!(engine.player_harnesses[0].intent.commit_ticks, 0);
    }

    #[test]
    fn m59_calm_off_ball_defender_respects_iq_cadence_and_wakes_on_switch_call() {
        let mut engine = make_live_engine(92);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        engine.state.sim_tick = 40;
        engine.state.ball.owner_slot = Some(0);
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];
        for i in 0..5 {
            engine.state.players[usize::from(h[i])].x_m = 6.0 + i as f64 * 0.8;
            engine.state.players[usize::from(h[i])].y_m = (i as f64 - 2.0) * 2.5;
            engine.state.players[usize::from(h[i])].action_state = PlayerActionState::Idle;
            engine.state.players[usize::from(a[i])].x_m = 7.0 + i as f64 * 0.8;
            engine.state.players[usize::from(a[i])].y_m = (i as f64 - 2.0) * 2.5;
            engine.state.players[usize::from(a[i])].paint_timer_ds = 0;
        }
        engine.update_all_player_beliefs();
        // Away off-ball defender slot 7 (pos 2) in calm set defense with future next_decision_tick
        engine.player_harnesses[7].intent = ActiveIntent {
            kind: IntentKind::DenyPass,
            target_slot: 2,
            target_xy: [10.0, 0.0], // > 0.45m away so cooldown applies
            start_tick: 38,
            commit_ticks: 6,
            elapsed_ticks: 1,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 0.9,
            action_engaged: false,
        };
        engine.player_harnesses[7].next_decision_tick = 45;
        engine.decide_player_intent(7, 0, 1);
        assert_eq!(
            engine.player_harnesses[7].next_decision_tick, 45,
            "calm off-ball defender must respect next_decision_tick IQ cadence"
        );

        // Now teammate slot 5 emits SwitchCall audio cue -> slot 7 must wake up immediately
        engine.player_harnesses[7].belief.actors[5].signal_cue = PublicCue::SwitchCall as u8;
        engine.decide_player_intent(7, 0, 1);
        assert_ne!(
            engine.player_harnesses[7].next_decision_tick, 45,
            "teammate SwitchCall audio cue must immediately wake off-ball defender"
        );
    }
}

#[cfg(test)]
mod wave3_tests {
    use super::*;
    use crate::config_ir::{AttrIdx, RuleSet};
    use crate::enums::{BallState, CommandSide, GamePhase, PlayerActionState};
    use crate::model::NullSimSink;

    pub(super) fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine
    }

    fn install_read_rule_catalog(engine: &mut SimulationEngine) {
        use crate::tactical_ir::*;
        let zero_bias = OffensiveUtilityBias {
            pullup_3_bias: 0.0,
            downhill_drive_bias: 0.0,
            short_roll_pass_bias: 0.0,
            pop_out_bias: 0.0,
            post_punish_bias: 0.0,
            weakside_cut_bias: 0.0,
            swing_reset_bias: 0.0,
        };
        let mut zone_bias = zero_bias;
        zone_bias.weakside_cut_bias = 0.18;
        zone_bias.swing_reset_bias = 0.15;
        let mut press_bias = zero_bias;
        press_bias.downhill_drive_bias = 0.20;
        press_bias.short_roll_pass_bias = 0.15;
        let cmp = |key: u16| crate::config_ir::PredicateExpr::Cmp {
            subject: 4,
            metric_key: key,
            op: 2,
            val: 0.5,
        };
        let rule_set = CompiledOffensiveReadRuleSet {
            read_rule_set_id: 0,
            rules: vec![
                CompiledOffensiveReadRule {
                    predicates: vec![cmp(74)],
                    utility_biases: zone_bias,
                    chain_action: Some(0),
                },
                CompiledOffensiveReadRule {
                    predicates: vec![cmp(75)],
                    utility_biases: press_bias,
                    chain_action: Some(0),
                },
            ],
        };
        let profile = CompiledSituationalProfile {
            situation: GameSituation::RegularHalfcourt,
            spacing_id: 0,
            action_weights: vec![(0, 1.0)],
            read_rule_set_id: 0,
            matchup_hunt: None,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: 120,
                crash_offensive_rebounders: 1,
            },
        };
        let plan = |team_id| CompiledTeamGameplan {
            team_id,
            role_defs: vec![],
            situational_profiles: vec![profile.clone()],
            defense_gameplan_id: 0,
            defense_situational_overrides: vec![],
            rotation_script: Default::default(),
        };
        let action = CompiledActionTrigger {
            name: crate::PlayId::new("test_action").expect("test action"),
            action_id: 0,
            min_shot_clock_ds: 0,
            step_count: 1,
            steps: [
                Some(CompiledActionStep {
                    primitive_count: 1,
                    primitives: [
                        Some(CompiledCoopPrimitive::OffBallScreen {
                            screener_role: 0,
                            beneficiary_role: 1,
                            style: OffBallScreenStyle::PinDown,
                        }),
                        None,
                    ],
                    advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 3 },
                    default_next: ACTION_STEP_TERMINAL,
                    branch_count: 0,
                    branches: [None; MAX_STEP_BRANCHES],
                }),
                None,
                None,
                None,
                None,
                None,
            ],
        };
        let spacing = CompiledSpacingTopology {
            topology_id: 0,
            anchors: [CompiledSpacingAnchor {
                dist_rim_m: 7.2,
                angle_rad: 0.0,
                side_policy: SidePolicy::Center,
                float_radius_m: 0.7,
                role_id: 0,
            }; 5],
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        };
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![action],
            read_rule_sets: vec![rule_set],
            team_gameplans: vec![plan(0), plan(1)],
            role_names: vec![],
        });
        engine.state.active_play_id[0] = crate::PlayId::new("test_action").expect("test action");
        engine.state.active_play_id[1] = crate::PlayId::new("test_action").expect("test action");
    }

    #[test]
    fn test_wave3_offball_teammates_in_backcourt_advance_when_handler_crosses_midcourt() {
        let mut engine = make_live_engine(101);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);

        // 持球人 slot 0 已先过中线进入前场，但 3 名无球队友（slot 2, 3, 4）仍在后场
        let off_coords = [
            (attack_dir * 3.8, 0.2),   // handler in frontcourt
            (attack_dir * 7.5, 4.5),   // teammate already in frontcourt
            (-attack_dir * 3.5, -3.2), // off-ball still in backcourt
            (-attack_dir * 5.2, 1.0),  // off-ball still in backcourt
            (-attack_dir * 4.4, 4.2),  // off-ball still in backcourt
        ];
        for (i, &(x, y)) in off_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
        let def_coords = [
            (attack_dir * 5.5, 0.3),
            (attack_dir * 8.8, 4.2),
            (attack_dir * 2.0, -2.5),
            (attack_dir * 4.5, 1.0),
            (attack_dir * 3.0, 3.8),
        ];
        for (i, &(x, y)) in def_coords.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(a[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }

        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [off_coords[0].0, off_coords[0].1, 1.1];
        engine.state.ball_in_frontcourt = true;
        engine.state.sim_tick = 15;

        engine.update_all_player_beliefs();
        for slot in [2usize, 3, 4] {
            engine.player_harnesses[slot].next_decision_tick = 0;
            engine.decide_player_intent(slot, 0, 1);
            let intent = engine.player_harnesses[slot].intent;
            assert_eq!(
                intent.kind,
                IntentKind::Relocate,
                "backcourt off-ball slot {slot} must Relocate to frontcourt instead of freezing in backcourt"
            );
            let advance_m = (intent.target_xy[0] - off_coords[slot].0) * attack_dir;
            assert!(
                advance_m >= 1.2,
                "backcourt off-ball slot {slot} target_x={:.2} (start={:.2}, advance={advance_m:.2}m) must advance toward frontcourt (attack_dir={attack_dir})",
                intent.target_xy[0],
                off_coords[slot].0
            );
        }
    }

    #[test]
    fn test_wave3_shooter_gravity_decays_in_backcourt_no_fullcourt_tight_press() {
        let mut engine = make_live_engine(102);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // 将进攻方 slot 1 设为顶级 99 三分射手，防守方 slot 6（away pos 1）对位他
        let shooter_r = usize::from(h[1]) % 15;
        engine.teams[0].players[shooter_r].attributes[AttrIdx::ThreePoint] = 99;
        engine.state.defense_plans[1].matchups_mut()[1] = 1;

        // 持球人 slot 0 在中线附近，避免近筐突破协防干扰
        engine.state.players[usize::from(h[0])].x_m = attack_dir * 2.5;
        engine.state.players[usize::from(h[0])].y_m = 0.0;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [attack_dir * 2.5, 0.0, 1.1];
        engine.state.sim_tick = 20;

        // 场景 A：射手在前场有效三分射程内（距篮筐 ~7.4m）
        let fc_x = rim_xy.0 - attack_dir * 7.2;
        let fc_y = 1.6;
        engine.state.players[usize::from(h[1])].x_m = fc_x;
        engine.state.players[usize::from(h[1])].y_m = fc_y;
        engine.state.players[usize::from(a[1])].x_m = fc_x + attack_dir * 1.2;
        engine.state.players[usize::from(a[1])].y_m = fc_y - 0.3;
        engine.player_harnesses[6].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_fc = engine.extract_affordances(6, 0, 1);
        let deny_fc = aff_fc
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::DenyPass)
            .expect("frontcourt DenyPass must exist");
        let fc_gap = libm::hypot(deny_fc.target_xy[0] - fc_x, deny_fc.target_xy[1] - fc_y);

        // 场景 B：同一名 99 三分射手退到后场油漆区附近（距进攻篮筐 > 18m）
        let bc_x = -attack_dir * 8.0;
        let bc_y = 1.6;
        engine.state.players[usize::from(h[1])].x_m = bc_x;
        engine.state.players[usize::from(h[1])].y_m = bc_y;
        engine.state.players[usize::from(a[1])].x_m = bc_x + attack_dir * 2.5;
        engine.state.players[usize::from(a[1])].y_m = bc_y - 0.3;
        engine.player_harnesses[6].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_bc = engine.extract_affordances(6, 0, 1);
        let deny_bc = aff_bc
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::DenyPass)
            .expect("backcourt DenyPass must exist");
        let bc_gap = libm::hypot(deny_bc.target_xy[0] - bc_x, deny_bc.target_xy[1] - bc_y);

        assert!(
            bc_gap > fc_gap + 0.65,
            "backcourt shooter_gravity must decay so defender gives cushion instead of fullcourt tight press: bc_gap={bc_gap:.2}, fc_gap={fc_gap:.2}"
        );
        assert!(
            deny_fc.expected_value > deny_bc.expected_value + 0.30,
            "frontcourt stay_value ({:.3}) must exceed backcourt stay_value ({:.3})",
            deny_fc.expected_value,
            deny_bc.expected_value
        );
    }

    #[test]
    fn test_wave3_help_rim_decentralized_deduplication_prevents_paint_pileup() {
        let mut engine = make_live_engine(103);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // 持球人 slot 0 正在向篮筐突破
        let handler_x = rim_xy.0 - attack_dir * 4.5;
        engine.state.players[usize::from(h[0])].x_m = handler_x;
        engine.state.players[usize::from(h[0])].y_m = 2.0;
        engine.state.players[usize::from(h[0])].action_state = PlayerActionState::Drive;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [handler_x, 2.0, 1.1];

        // 弱侧进攻人 slot 2 与弱侧防守人 slot 7（away pos 2）在弱侧翼
        engine.state.players[usize::from(h[2])].x_m = rim_xy.0 - attack_dir * 4.8;
        engine.state.players[usize::from(h[2])].y_m = -5.2;
        engine.state.players[usize::from(a[2])].x_m = rim_xy.0 - attack_dir * 4.0;
        engine.state.players[usize::from(a[2])].y_m = -3.8;
        engine.state.defense_plans[1].matchups_mut()[2] = 2;

        // 其余防守队友先放在远离篮筐的位置（无护框者）
        for pos in [0usize, 1, 3, 4] {
            engine.state.players[usize::from(a[pos])].x_m = rim_xy.0 - attack_dir * 7.5;
            engine.state.players[usize::from(a[pos])].y_m = 3.0 + pos as f64 * 0.5;
            engine.state.players[usize::from(a[pos])].vx_m_s = 0.0;
            engine.state.players[usize::from(a[pos])].vy_m_s = 0.0;
        }
        engine.state.sim_tick = 25;
        engine.player_harnesses[7].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_alone = engine.extract_affordances(7, 0, 1);
        let help_alone = aff_alone
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::HelpRim)
            .expect("HelpRim affordance must exist when rim is unguarded");
        let util_alone = policy::affordance_utility(help_alone);

        // 场景 B：已有另一名防守队友（away pos 4, slot 9）位于篮下护框（距篮筐 1.6m）
        engine.state.players[usize::from(a[4])].x_m = rim_xy.0 - attack_dir * 1.6;
        engine.state.players[usize::from(a[4])].y_m = 0.2;
        engine.player_harnesses[7].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();
        let aff_covered = engine.extract_affordances(7, 0, 1);
        let help_covered = aff_covered
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::HelpRim)
            .expect("HelpRim affordance must still be evaluated");
        let util_covered = policy::affordance_utility(help_covered);

        assert!(
            help_covered.risk_cost >= help_alone.risk_cost + 0.50,
            "HelpRim risk_cost must rise when a closer teammate already protects the rim: covered={:.3}, alone={:.3}",
            help_covered.risk_cost,
            help_alone.risk_cost
        );
        assert!(
            util_covered + 0.50 <= util_alone,
            "HelpRim net utility must decay significantly when rim is already covered: covered={util_covered:.3}, alone={util_alone:.3}"
        );
    }

    #[test]
    fn test_wave3_motor_facing_rad_consumed_by_l1_kinematics() {
        let mut engine = make_live_engine(104);
        let h = engine.state.team_states[0].active_lineup_slots;
        let target_slot = 2usize; // off-ball home player
        let roster = usize::from(h[target_slot]);

        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.players[usize::from(h[0])].x_m = 5.0;
        engine.state.players[usize::from(h[0])].y_m = 0.0;
        engine.state.ball.position_m = [5.0, 0.0, 1.1];

        // 球员站在 (6.0, 4.0)，初始朝向 0.0；L3 下发明确期望朝向 1.9 rad（与朝向球的方向明显不同）
        let p = &mut engine.state.players[roster];
        p.x_m = 6.0;
        p.y_m = 4.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.facing_rad = 0.0;

        let desired_facing = 1.9_f64;
        engine.player_harnesses[target_slot].motor = MotorCommand {
            target_xy: [6.0, 4.0],
            speed_mode: SpeedMode::HoldGround,
            facing_rad: desired_facing,
            active: true,
            action_override: None,
            holding_screen: false,
            crash_board: false,
            avoidance_exempt: false,
        };

        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);
        let mut off_xy = [(0.0, 0.0); 5];
        let mut off_active = [false; 5];
        for i in 0..5 {
            let r = h[i];
            if r != crate::enums::ROSTER_IDX_NONE {
                off_xy[i] = (
                    engine.state.players[usize::from(r)].x_m,
                    engine.state.players[usize::from(r)].y_m,
                );
                off_active[i] = true;
            }
        }
        let _ = (&off_xy, &off_active);
        let kin_plans = engine.compute_kinematic_plans(
            crate::engine::l1_physics::kinematics::KinematicPlanContext { off_idx: 0 },
        );
        let _ = engine.build_ccd_actors(crate::engine::l1_physics::kinematics::CcdBuildContext {
            off_idx: 0,
            owner_slot_opt: Some(0),
            ball_xy: (5.0, 0.0),
            rim_xy,
            plans: &kin_plans.plans,
        });

        let new_facing = engine.state.players[roster].facing_rad;
        assert!(
            new_facing > 0.25 && new_facing <= desired_facing + 1.0e-6,
            "L1 kinematics must consume MotorCommand.facing_rad ({desired_facing}) under angular rate limit; got {new_facing}"
        );
    }

    fn strip_rust_comments(src: &str) -> String {
        let bytes = src.as_bytes();
        let mut out = String::with_capacity(src.len());
        let mut i = 0;
        let mut block_depth = 0usize;
        let mut in_line_comment = false;
        while i < bytes.len() {
            if in_line_comment {
                if bytes[i] == b'\n' {
                    in_line_comment = false;
                    out.push('\n');
                }
                i += 1;
                continue;
            }
            if block_depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    block_depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    block_depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                in_line_comment = true;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth = 1;
                i += 2;
            } else {
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }

    #[test]
    fn test_m60_switch_idempotency_blocks_same_screen_ping_pong_and_roundtrips_plh1() {
        let mut engine = make_live_engine(42);
        engine.state.possession_id = 12;
        engine.state.sim_tick = 100;
        engine.state.possession_side = Some(crate::CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let off_pos = [
            (6.5, 0.0),
            (7.6, 0.8),
            (10.0, -4.0),
            (10.0, 4.0),
            (11.0, 0.0),
        ];
        let def_pos = [
            (7.4, 0.2),
            (8.2, 0.6),
            (11.0, -3.5),
            (11.0, 3.5),
            (12.0, 0.0),
        ];
        for i in 0..5 {
            engine.state.players[usize::from(h[i])].x_m = off_pos[i].0;
            engine.state.players[usize::from(h[i])].y_m = off_pos[i].1;
            engine.state.players[usize::from(a[i])].x_m = def_pos[i].0;
            engine.state.players[usize::from(a[i])].y_m = def_pos[i].1;
        }
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];
        engine.update_all_player_beliefs();

        // Tick 100: away pos 0 initiates SwitchAssign onto off 1
        engine.player_harnesses[5].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 1,
            target_xy: [7.6, 0.8],
            start_tick: 100,
            commit_ticks: 5,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };
        engine.translate_all_intents_to_motor(0, 1);
        assert_eq!(engine.state.defense_plans[1].matchups()[0], 1);
        assert_eq!(engine.state.defense_plans[1].matchups()[1], 0);
        // Both initiator and partner must transition out of SwitchAssign and record cooldown
        assert_ne!(
            engine.player_harnesses[5].intent.kind,
            IntentKind::SwitchAssign
        );
        assert_eq!(engine.player_harnesses[5].last_switch_pair_mask, 0b11);
        assert_eq!(engine.player_harnesses[6].last_switch_pair_mask, 0b11);
        assert_eq!(engine.player_harnesses[5].last_switch_tick, 100);
        assert_eq!(engine.player_harnesses[6].last_switch_tick, 100);

        // Tick 101: even if partner tries to SwitchAssign back onto off 1, cooldown blocks ping-pong
        engine.state.sim_tick = 101;
        engine.player_harnesses[6].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 1,
            target_xy: [7.6, 0.8],
            start_tick: 101,
            commit_ticks: 5,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };
        engine.translate_all_intents_to_motor(0, 1);
        assert_eq!(
            engine.state.defense_plans[1].matchups()[0],
            1,
            "same-screen switch ping-pong must be blocked within cooldown window"
        );
        assert_eq!(engine.state.defense_plans[1].matchups()[1], 0);
        assert_ne!(
            engine.player_harnesses[6].intent.kind,
            IntentKind::SwitchAssign
        );

        // PLH1 TLV round-trip preserves last_switch_pair_mask and last_switch_tick
        let mut buf = Vec::new();
        harness::write_plh1_tlv(&engine.player_harnesses, &mut buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&buf);
        let decoded = harness::read_plh1_tlv_opt(&mut r).unwrap().unwrap();
        assert_eq!(decoded[5].last_switch_pair_mask, 0b11);
        assert_eq!(decoded[5].last_switch_tick, 100);
        assert_eq!(decoded[6].last_switch_pair_mask, 0b11);
        assert_eq!(decoded[6].last_switch_tick, 100);
    }

    #[test]
    fn test_m62_pre_switch_sets_audit_flag_and_roundtrips_plh1() {
        let mut engine = make_live_engine(42);
        engine.state.possession_id = 20;
        engine.state.sim_tick = 150;
        engine.state.possession_side = Some(crate::CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        engine.coach_intents[1].pre_switch_enabled = true;
        *engine.state.defense_plans[1].matchups_mut() = [0, 1, 2, 3, 4];
        engine.update_all_player_beliefs();
        // Handler slot 0 calls screen targeting slot 4
        engine.player_harnesses[7].belief.actors[0].signal_cue = crate::PublicCue::CallScreen as u8;
        engine.player_harnesses[7].belief.actors[0].signal_target_slot = 4;

        // Off-ball PreSwitch: away pos 2 switches onto off 4 (neither is ball owner 0)
        engine.player_harnesses[7].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 4,
            target_xy: [11.0, 0.0],
            start_tick: 150,
            commit_ticks: 4,
            elapsed_ticks: 0,
            abort_mask: abort_flags::POSSESSION_CHANGED,
            utility: 1.0,
            action_engaged: false,
        };
        engine.translate_all_intents_to_motor(0, 1);
        assert_eq!(engine.state.defense_plans[1].matchups()[2], 4);
        assert_eq!(engine.state.defense_plans[1].matchups()[4], 2);
        assert!(engine.player_harnesses[7].pre_switch_committed);
        assert!(engine.player_harnesses[9].pre_switch_committed);

        // PLH1 TLV round-trip preserves pre_switch_committed
        let mut buf = Vec::new();
        harness::write_plh1_tlv(&engine.player_harnesses, &mut buf);
        let mut r = crate::canonical_le_bytes::CanonicalReader::new(&buf);
        let decoded = harness::read_plh1_tlv_opt(&mut r).unwrap().unwrap();
        assert!(decoded[7].pre_switch_committed);
        assert!(decoded[9].pre_switch_committed);
        assert!(!decoded[5].pre_switch_committed);
    }

    #[test]
    fn test_wave3_zero_hardcoding_source_scan() {
        let aff_src = strip_rust_comments(include_str!("affordance.rs"));
        let perc_src = strip_rust_comments(include_str!("perception.rs"));
        let motor_src = strip_rust_comments(include_str!("motor.rs"));
        let policy_src = strip_rust_comments(include_str!("policy.rs"));

        for forbidden in [
            "match slot % 5",
            "slot % 5 >= 3",
            "!self.state.ball_in_frontcourt",
            "!in_frontcourt",
            "&& self.state.ball_in_frontcourt",
            "elapsed_ticks >= 6",
            "elapsed_ticks >= 10",
        ] {
            assert!(
                !aff_src.contains(forbidden),
                "affordance.rs must not contain hardcoded pattern: {forbidden}"
            );
        }

        for forbidden in ["d_pos in 3..5", "clamp(-14.5, 14.5)", "clamp(-7.8, 7.8)"] {
            assert!(
                !perc_src.contains(forbidden),
                "perception.rs must not contain hardcoded pattern: {forbidden}"
            );
        }

        for forbidden in [
            "match slot % 5",
            "slot % 5 >= 3",
            "!self.state.ball_in_frontcourt",
            "&& self.state.ball_in_frontcourt",
        ] {
            assert!(
                !motor_src.contains(forbidden),
                "motor.rs must not contain hardcoded pattern: {forbidden}"
            );
        }

        for forbidden in [
            "match slot % 5",
            "slot % 5 >= 3",
            "if !self.state.ball_in_frontcourt",
            "|| !self.state.ball_in_frontcourt",
            "&& !self.state.ball_in_frontcourt",
            "&& self.state.ball_in_frontcourt",
        ] {
            assert!(
                !policy_src.contains(forbidden),
                "policy.rs must not contain hardcoded pattern: {forbidden}"
            );
        }
    }

    #[test]
    fn test_wave4a_epv_alignment_open_shot_pass_beat_hold_and_call_screen_with_decay() {
        let mut engine = make_live_engine(140);
        // This probe compares EPV within a screen-capable lineup. Do not let
        // an unrelated opening-concept draw replace that condition with PostIso.
        use super::super::l4_coach::coach_intent::OffensiveRole;
        let coach = &mut engine.coach_intents[0];
        coach.slot_roles[0] = OffensiveRole::PrimaryInitiator;
        coach.slot_roles[4] = OffensiveRole::RollBig;
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let attack_dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim_xy = engine.geom.rim_xy(attack_dir);

        // 进攻时间充裕 sc_ds = 200 (20.0s)
        engine.state.shot_clock_ds = Some(200);
        engine.state.backcourt_8s_timer_ds = 0;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);

        // 场景 A：持球人 slot 0 在弧顶面对贴防，大个子 slot 4 在附近可设掩护，
        // 但队友 slot 1 在侧翼三分线外大空位（距最近防守人 > 3.5m）
        let handler_x = rim_xy.0 - attack_dir * 7.8;
        let handler_y = 0.0;
        engine.state.players[usize::from(h[0])].x_m = handler_x;
        engine.state.players[usize::from(h[0])].y_m = handler_y;
        engine.state.players[usize::from(h[0])].vx_m_s = 0.0;
        engine.state.players[usize::from(h[0])].vy_m_s = 0.0;
        engine.state.ball.position_m = [handler_x, handler_y, 1.1];

        // 队友 slot 1 在右翼大空位三分（确保三分属性良好）
        let shooter_x = rim_xy.0 - attack_dir * 5.6;
        let shooter_y = 5.4;
        engine.state.players[usize::from(h[1])].x_m = shooter_x;
        engine.state.players[usize::from(h[1])].y_m = shooter_y;
        engine.state.players[usize::from(h[1])].vx_m_s = 0.0;
        engine.state.players[usize::from(h[1])].vy_m_s = 0.0;
        engine.teams[0].players[usize::from(h[1]) % 15].attributes
            [hoops_spec::AttrIdx::ThreePoint] = 85;

        // 队友 slot 4（大个子）在持球人附近 3.5m，可触发 CallScreen
        engine.state.players[usize::from(h[4])].x_m = handler_x + attack_dir * 2.0;
        engine.state.players[usize::from(h[4])].y_m = -2.5;
        engine.teams[0].players[usize::from(h[4]) % 15]
            .physical
            .height_cm = 210.0;
        engine.teams[0].players[usize::from(h[4]) % 15].attributes[hoops_spec::AttrIdx::Strength] =
            86;

        // 其余进攻队友拉开
        engine.state.players[usize::from(h[2])].x_m = rim_xy.0 - attack_dir * 6.0;
        engine.state.players[usize::from(h[2])].y_m = -5.5;
        engine.state.players[usize::from(h[3])].x_m = rim_xy.0 - attack_dir * 1.5;
        engine.state.players[usize::from(h[3])].y_m = -6.2;

        // 防守人：slot 5 紧贴持球人（1.2m），其余防守人远离右翼大空位射手
        engine.state.players[usize::from(a[0])].x_m = handler_x + attack_dir * 1.2;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        for (pos, &def_r) in a.iter().enumerate().skip(1) {
            engine.state.players[usize::from(def_r)].x_m = rim_xy.0 - attack_dir * 2.5;
            engine.state.players[usize::from(def_r)].y_m = -1.5 - pos as f64 * 0.8;
            engine.state.players[usize::from(def_r)].vx_m_s = 0.0;
            engine.state.players[usize::from(def_r)].vy_m_s = 0.0;
        }

        engine.state.sim_tick = 30;
        engine.state.ball.last_pass_completed_tick = 0;
        engine.player_harnesses[0].intent.kind = IntentKind::Hold;
        engine.player_harnesses[0].intent.elapsed_ticks = 0;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();

        let aff_a = engine.extract_affordances(0, 0, 1);
        let pass_open = aff_a
            .as_slice()
            .iter()
            .filter(|c| c.kind == IntentKind::Pass && c.target_slot == 1)
            .map(policy::affordance_utility)
            .next()
            .expect("Pass to wide-open shooter slot 1 must exist");
        let hold_fresh = aff_a
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Hold)
            .map(policy::affordance_utility)
            .expect("Hold affordance must exist");
        let call_screen_fresh = aff_a
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::CallScreen)
            .map(policy::affordance_utility)
            .expect("CallScreen affordance must exist under pressure with big nearby");

        assert!(
            pass_open > hold_fresh,
            "At sc_ds=200, pass to wide-open 3PT teammate ({pass_open:.3}) must beat fresh Hold ({hold_fresh:.3})"
        );
        assert!(
            pass_open > call_screen_fresh,
            "At sc_ds=200, pass to wide-open 3PT teammate ({pass_open:.3}) must beat fresh CallScreen ({call_screen_fresh:.3})"
        );

        // 场景 B：持球人自身处于大空位三分（距最近防守人 > 3.2m），sc_ds = 200
        engine.teams[0].players[usize::from(h[0]) % 15].attributes
            [hoops_spec::AttrIdx::ThreePoint] = 85;
        engine.state.players[usize::from(a[0])].x_m = rim_xy.0 - attack_dir * 3.5;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        engine.state.ball.last_pass_completed_tick = 28;
        engine.state.ball.last_passer_roster_idx = Some(h[1]);
        engine.state.players[usize::from(h[0])].dribbles_since_catch = 0;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();

        let aff_b = engine.extract_affordances(0, 0, 1);
        let shoot_open = aff_b
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Shoot)
            .map(policy::affordance_utility)
            .expect("Shoot affordance must exist");
        let hold_b = aff_b
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Hold)
            .map(policy::affordance_utility)
            .expect("Hold affordance must exist");

        assert!(
            shoot_open > hold_b,
            "At sc_ds=200, wide-open 3PT shoot ({shoot_open:.3}) must beat Hold ({hold_b:.3})"
        );

        // 场景 C：持续 Hold 超过 2 秒（elapsed_ticks = 22, 2.2s）后 Hold 效用平滑衰减；
        // 且持续 CallScreen 超过 2 秒（elapsed_ticks = 22, 2.2s）后 CallScreen 效用同样平滑衰减
        engine.state.players[usize::from(a[0])].x_m = handler_x + attack_dir * 1.2;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        engine.player_harnesses[0].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();

        engine.player_harnesses[0].intent.kind = IntentKind::Hold;
        engine.player_harnesses[0].intent.elapsed_ticks = 22;
        let hold_stale = engine
            .extract_affordances(0, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Hold)
            .map(policy::affordance_utility)
            .expect("Hold affordance must exist");
        assert!(
            hold_stale + 0.15 < hold_fresh,
            "Hold utility must decay smoothly after >2s stagnation: fresh={hold_fresh:.3}, stale(2.2s)={hold_stale:.3}"
        );

        engine.player_harnesses[0].intent.kind = IntentKind::CallScreen;
        engine.player_harnesses[0].intent.elapsed_ticks = 22;
        let call_screen_stale = engine
            .extract_affordances(0, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::CallScreen)
            .map(policy::affordance_utility)
            .expect("CallScreen affordance must exist");
        assert!(
            call_screen_stale + 0.15 < call_screen_fresh,
            "CallScreen utility must decay smoothly after >2s waiting: fresh={call_screen_fresh:.3}, stale(2.2s)={call_screen_stale:.3}"
        );
    }

    #[test]
    fn m63_zone_2_3_five_spot_formation_and_180_symmetry() {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;

        // Home offense (attack_dir = +1) vs Away 2-3 Zone
        let mut e_home = make_live_engine(6301);
        e_home.state.ball.ball_state = BallState::Held;
        e_home.state.game_phase = crate::enums::GamePhase::LiveBall;
        e_home.coach_intents[1].shell_structure = DefensiveShellStructure::Zone23;
        let dir_h = crate::rules::attack_direction(e_home.state.quarter, 0);
        let rim_h = e_home.geom.rim_xy(dir_h);
        let h_lineup = e_home.state.team_states[0].active_lineup_slots;
        let a_lineup = e_home.state.team_states[1].active_lineup_slots;

        // Place handler on right wing (+y)
        let h_xy = [rim_h.0 - dir_h * 7.2, 2.6];
        e_home.state.players[usize::from(h_lineup[0])].x_m = h_xy[0];
        e_home.state.players[usize::from(h_lineup[0])].y_m = h_xy[1];
        e_home.state.ball.owner_slot = Some(0);
        e_home.state.ball.position_m = [h_xy[0], h_xy[1], 1.0];
        for (i, &r) in h_lineup.iter().enumerate().skip(1) {
            e_home.state.players[usize::from(r)].x_m = rim_h.0 - dir_h * 7.5;
            e_home.state.players[usize::from(r)].y_m = -5.0 + (i as f64) * 2.0;
        }
        for (i, &r) in a_lineup.iter().enumerate() {
            e_home.state.players[usize::from(r)].x_m = rim_h.0 - dir_h * 4.0;
            e_home.state.players[usize::from(r)].y_m = -2.0 + (i as f64);
            e_home.player_harnesses[5 + i].belief.last_update_tick = 0;
        }
        e_home.update_all_player_beliefs();

        let mut zone_targets_h = [[0.0_f64; 2]; 5];
        for (d_pos, slot_xy) in zone_targets_h.iter_mut().enumerate() {
            let aff = e_home.extract_affordances(5 + d_pos, 0, 1);
            let zone_cand = aff
                .as_slice()
                .iter()
                .find(|c| matches!(c.kind, IntentKind::DenyPass | IntentKind::HelpRim))
                .expect("Zone 2-3 defender must produce zone anchor affordance");
            *slot_xy = zone_cand.target_xy;
        }
        // Top 2 (pos 0,1) must be further from rim than bottom 3 (pos 2,3,4)
        let depth = |xy: [f64; 2]| (rim_h.0 - xy[0]) * dir_h;
        assert!(depth(zone_targets_h[0]) > depth(zone_targets_h[2]) + 1.0);
        assert!(depth(zone_targets_h[1]) > depth(zone_targets_h[3]) + 1.0);
        assert!(
            depth(zone_targets_h[4]) < 3.0,
            "Middle anchor must protect paint"
        );

        // Top-left guard (pos 0, side = +dir_h) must have GuardBall since ball is on +y wing
        let aff_top0 = e_home.extract_affordances(5, 0, 1);
        assert!(
            aff_top0
                .as_slice()
                .iter()
                .any(|c| c.kind == IntentKind::GuardBall),
            "Strong-side top zone guard must step out to GuardBall"
        );

        // 180-degree rotated Away offense vs Home 2-3 Zone
        let mut e_away = make_live_engine(6301);
        e_away.state.ball.ball_state = BallState::Held;
        e_away.state.game_phase = crate::enums::GamePhase::LiveBall;
        e_away.coach_intents[0].shell_structure = DefensiveShellStructure::Zone23;
        let dir_a = crate::rules::attack_direction(e_away.state.quarter, 1);
        let rim_a = e_away.geom.rim_xy(dir_a);
        let h2 = e_away.state.team_states[0].active_lineup_slots;
        let a2 = e_away.state.team_states[1].active_lineup_slots;

        e_away.state.players[usize::from(a2[0])].x_m = -h_xy[0];
        e_away.state.players[usize::from(a2[0])].y_m = -h_xy[1];
        e_away.state.ball.owner_slot = Some(5);
        e_away.state.ball.position_m = [-h_xy[0], -h_xy[1], 1.0];
        for (i, &r) in a2.iter().enumerate().skip(1) {
            e_away.state.players[usize::from(r)].x_m = -(rim_h.0 - dir_h * 7.5);
            e_away.state.players[usize::from(r)].y_m = -(-5.0 + (i as f64) * 2.0);
        }
        for (i, &r) in h2.iter().enumerate() {
            e_away.state.players[usize::from(r)].x_m = -(rim_h.0 - dir_h * 4.0);
            e_away.state.players[usize::from(r)].y_m = -(-2.0 + (i as f64));
            e_away.player_harnesses[i].belief.last_update_tick = 0;
        }
        let _ = rim_a;
        e_away.update_all_player_beliefs();

        for (d_pos, &home_xy) in zone_targets_h.iter().enumerate() {
            let aff = e_away.extract_affordances(d_pos, 1, 0);
            let zone_cand = aff
                .as_slice()
                .iter()
                .find(|c| matches!(c.kind, IntentKind::DenyPass | IntentKind::HelpRim))
                .expect("Rotated Zone 2-3 defender must produce zone anchor affordance");
            assert!(
                (zone_cand.target_xy[0] + home_xy[0]).abs() < 0.05
                    && (zone_cand.target_xy[1] + home_xy[1]).abs() < 0.05,
                "Zone 2-3 must be 180-degree symmetric for pos {d_pos}: home={:?}, away={:?}",
                home_xy,
                zone_cand.target_xy
            );
        }
    }

    #[test]
    fn m63_zone_box_out_picks_nearest_offensive_player() {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;

        let mut engine = make_live_engine(6302);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.game_phase = crate::enums::GamePhase::ReboundScramble;
        engine.coach_intents[1].shell_structure = DefensiveShellStructure::Zone23;
        let dir = crate::rules::attack_direction(engine.state.quarter, 0);
        let rim = engine.geom.rim_xy(dir);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Nominal matchup for Away pos 0 is Home pos 0 (far away at 9m),
        // while Home pos 4 is standing right next to Away pos 0 near the rim!
        engine.state.players[usize::from(a[0])].x_m = rim.0 - dir * 2.2;
        engine.state.players[usize::from(a[0])].y_m = 1.0;
        engine.state.players[usize::from(h[0])].x_m = rim.0 - dir * 9.5;
        engine.state.players[usize::from(h[0])].y_m = -4.0;
        for (i, &r) in h.iter().enumerate().take(4).skip(1) {
            engine.state.players[usize::from(r)].x_m = rim.0 - dir * 8.0;
            engine.state.players[usize::from(r)].y_m = -3.0 + (i as f64);
        }
        engine.state.players[usize::from(h[4])].x_m = rim.0 - dir * 2.6;
        engine.state.players[usize::from(h[4])].y_m = 1.2;
        engine.player_harnesses[5].belief.last_update_tick = 0;
        engine.update_all_player_beliefs();

        let aff = engine.extract_affordances(5, 0, 1);
        let box_out = aff
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::BoxOut)
            .expect("Zone BoxOut must be generated during ReboundScramble");
        assert_eq!(
            box_out.target_slot, 4,
            "Zone BoxOut must target nearest offensive player (slot 4), not nominal matchup slot 0"
        );
    }

    #[test]
    fn action_step_advances_on_public_step_condition_and_resets_timer() {
        let mut engine = make_live_engine(6405);
        install_read_rule_catalog(&mut engine);
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        for _ in 0..2 {
            engine.step_tactical_action(0);
            assert_eq!(engine.state.play_phase_idx[0], 0);
        }
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 1);
        assert_eq!(engine.state.play_phase_elapsed_ds[0], 0);
    }

    #[test]
    fn action_step_primitives_are_strictly_gated_by_play_phase_idx() {
        let mut engine = make_live_engine(6407);
        install_read_rule_catalog(&mut engine);
        engine.state.play_phase_idx[0] = 0;
        assert!(engine.active_action_step(0).is_some());
        assert_eq!(
            engine.active_step_offball_screen(0).map(|(_, _, s)| s),
            Some(crate::tactical_ir::OffBallScreenStyle::PinDown)
        );
        // Once phase advances past step_count (1 step in test fixture), no stale step remains active.
        engine.state.play_phase_idx[0] = 1;
        assert!(engine.active_action_step(0).is_none());
        assert!(engine.active_step_offball_screen(0).is_none());
    }

    #[test]
    fn defense_gameplan_offball_screen_rule_is_consumed_for_active_action() {
        let mut engine = make_live_engine(6406);
        install_read_rule_catalog(&mut engine);
        let gp = engine
            .defenses
            .get_mut(&crate::GameplanId::new("drop_base").expect("default defense id"))
            .expect("default defense plan");
        gp.offball_screen_rules = vec![crate::config_ir::CompiledOffBallScreenRule {
            style: Some(crate::tactical_ir::OffBallScreenStyle::PinDown),
            predicates: vec![],
            coverage: crate::config_ir::OffBallScreenCoverage::GoUnder,
        }];
        assert_eq!(
            engine.active_offball_screen_coverage(1),
            Some(crate::config_ir::OffBallScreenCoverage::GoUnder)
        );
    }

    #[test]
    fn m63_zone_read_rule_biases_offense_when_zone_shell_is_observed() {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;
        let mut engine = make_live_engine(6303);
        install_read_rule_catalog(&mut engine);
        engine.coach_intents[1].shell_structure = DefensiveShellStructure::Zone23;
        let zone = engine.offensive_read_context(0, 4, 120);
        assert_eq!(zone.matched_rules, 1);
        assert!(zone.bias.weakside_cut_bias > 0.0);
        assert!(zone.bias.swing_reset_bias > 0.0);
        assert_eq!(zone.chained_action_id, Some(0));

        engine.coach_intents[1].shell_structure = DefensiveShellStructure::ManToMan;
        let man = engine.offensive_read_context(0, 4, 120);
        assert_eq!(man.matched_rules, 0);
        assert_eq!(man.bias.weakside_cut_bias, 0.0);
    }

    #[test]
    fn m63_zone_edge_cases_ball_y_zero_nba_3sec_inactive_boxout_and_corner_overload() {
        use crate::engine::l4_coach::coach_intent::DefensiveShellStructure;

        // (a) ball_y == 0.0 symmetry & NBA 3-sec paint-edge step-out for pos 4
        let mut e = make_live_engine(6304);
        e.state.game_phase = crate::enums::GamePhase::LiveBall;
        e.state.ball.ball_state = BallState::Held;
        e.coach_intents[1].shell_structure = DefensiveShellStructure::Zone23;
        let dir = crate::rules::attack_direction(e.state.quarter, 0);
        let rim = e.geom.rim_xy(dir);
        let h = e.state.team_states[0].active_lineup_slots;
        let a = e.state.team_states[1].active_lineup_slots;
        e.state.players[usize::from(h[0])].x_m = rim.0 - dir * 7.2;
        e.state.players[usize::from(h[0])].y_m = 0.0;
        e.state.ball.owner_slot = Some(0);
        e.state.ball.position_m = [rim.0 - dir * 7.2, 0.0, 1.0];
        // Set pos 4 paint_timer_ds = 10 under NBA rules -> must bias anchor to paint edge
        e.state.players[usize::from(a[4])].paint_timer_ds = 10;
        for (i, &r) in a.iter().enumerate() {
            e.state.players[usize::from(r)].x_m = rim.0 - dir * 3.0;
            e.state.players[usize::from(r)].y_m = 0.0;
            e.player_harnesses[5 + i].belief.last_update_tick = 0;
        }
        e.update_all_player_beliefs();
        // pos 0 wins ball_y == 0.0 GuardBall tie-break deterministically
        let aff0 = e.extract_affordances(5, 0, 1);
        assert!(aff0
            .as_slice()
            .iter()
            .any(|c| c.kind == IntentKind::GuardBall));
        let aff4 = e.extract_affordances(9, 0, 1);
        let help4 = aff4
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::HelpRim)
            .expect("Zone pos 4 must emit HelpRim");
        assert!(
            help4.target_xy[1].abs() >= e.geom.paint_width_m * 0.5 - 0.1,
            "NBA 3-sec >= 9ds must step pos 4 to paint edge: y={}",
            help4.target_xy[1]
        );

        // (b) Zone BoxOut when all offensive beliefs are inactive -> spreads laterally with 0xFF target
        e.state.game_phase = crate::enums::GamePhase::ReboundScramble;
        for o_slot in 0..5 {
            e.player_harnesses[5].belief.actors[o_slot].active = false;
            e.player_harnesses[6].belief.actors[o_slot].active = false;
        }
        let b0 = e
            .extract_affordances(5, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::BoxOut)
            .copied()
            .expect("BoxOut must exist");
        let b1 = e
            .extract_affordances(6, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::BoxOut)
            .copied()
            .expect("BoxOut must exist");
        assert_eq!(b0.target_slot, 0xFF);
        assert!(
            (b0.target_xy[1] - b1.target_xy[1]).abs() > 0.5,
            "Inactive-belief zone BoxOut must spread laterally across positions"
        );

        // (c) Zone read rule reacts to public shell state instead of hardcoded geometry.
        let mut e2 = make_live_engine(6305);
        install_read_rule_catalog(&mut e2);
        e2.coach_intents[1].shell_structure = DefensiveShellStructure::Zone23;
        let zone = e2.offensive_read_context(0, 1, 120);
        assert!(zone.matched_rules >= 1 && zone.bias.swing_reset_bias > 0.0);
    }

    #[test]
    fn m64_full_court_press_sideline_trap_deep_safety_and_180_symmetry() {
        use crate::engine::l4_coach::coach_intent::BallPressureZone;

        // Home offense in backcourt near sideline vs Away FullCourtPress
        let mut e_h = make_live_engine(6401);
        e_h.state.game_phase = crate::enums::GamePhase::LiveBall;
        e_h.state.ball.ball_state = BallState::Held;
        e_h.coach_intents[1].ball_pressure_zone = BallPressureZone::FullCourtPress;
        let dir_h = crate::rules::attack_direction(e_h.state.quarter, 0);
        let h = e_h.state.team_states[0].active_lineup_slots;
        let a = e_h.state.team_states[1].active_lineup_slots;

        let hx = -dir_h * 8.5;
        let hy = e_h.geom.half_width_m - 1.5;
        e_h.state.players[usize::from(h[0])].x_m = hx;
        e_h.state.players[usize::from(h[0])].y_m = hy;
        e_h.state.ball.owner_slot = Some(0);
        e_h.state.ball.position_m = [hx, hy, 1.0];
        // Place Away defenders: pos 0 on-ball, pos 1 close trapper, pos 2/3 further, pos 4 deep safety
        e_h.state.players[usize::from(a[0])].x_m = hx + dir_h * 1.1;
        e_h.state.players[usize::from(a[0])].y_m = hy - 0.5;
        e_h.state.players[usize::from(a[1])].x_m = hx + dir_h * 2.5;
        e_h.state.players[usize::from(a[1])].y_m = hy - 2.0;
        e_h.state.players[usize::from(a[2])].x_m = -dir_h * 3.0;
        e_h.state.players[usize::from(a[2])].y_m = -4.0;
        e_h.state.players[usize::from(a[3])].x_m = -dir_h * 2.0;
        e_h.state.players[usize::from(a[3])].y_m = -5.5;
        e_h.state.players[usize::from(a[4])].x_m = dir_h * 2.0;
        e_h.state.players[usize::from(a[4])].y_m = 0.0;
        for i in 0..5 {
            e_h.player_harnesses[5 + i].belief.last_update_tick = 0;
        }
        e_h.update_all_player_beliefs();

        // On-ball pos 0 presses aggressively
        let aff0 = e_h.extract_affordances(5, 0, 1);
        let gb0 = aff0
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::GuardBall)
            .expect("FCP on-ball must press with GuardBall");
        // Closest off-ball pos 1 springs sideline 2v1 trap
        let aff1 = e_h.extract_affordances(6, 0, 1);
        let trap1 = aff1
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::GuardBall)
            .expect("Closest FCP defender near sideline must spring 2v1 GuardBall trap");
        // Pos 2 does NOT double-trap
        let aff2 = e_h.extract_affordances(7, 0, 1);
        assert!(
            !aff2
                .as_slice()
                .iter()
                .any(|c| c.kind == IntentKind::GuardBall),
            "Non-closest FCP defender must not pile onto sideline trap"
        );
        // Pos 4 stays deep safety (HelpRim)
        let aff4 = e_h.extract_affordances(9, 0, 1);
        let safe4 = aff4
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::HelpRim)
            .expect("FCP pos 4 must act as deep safety HelpRim");
        assert!(
            safe4.target_xy[0] * dir_h > 0.0,
            "Deep safety must stay on frontcourt side"
        );

        // 180-degree rotated Away offense vs Home FullCourtPress
        let mut e_a = make_live_engine(6401);
        e_a.state.game_phase = crate::enums::GamePhase::LiveBall;
        e_a.state.ball.ball_state = BallState::Held;
        e_a.coach_intents[0].ball_pressure_zone = BallPressureZone::FullCourtPress;
        let h2 = e_a.state.team_states[0].active_lineup_slots;
        let a2 = e_a.state.team_states[1].active_lineup_slots;
        e_a.state.players[usize::from(a2[0])].x_m = -hx;
        e_a.state.players[usize::from(a2[0])].y_m = -hy;
        e_a.state.ball.owner_slot = Some(5);
        e_a.state.ball.position_m = [-hx, -hy, 1.0];
        e_a.state.players[usize::from(h2[0])].x_m = -(hx + dir_h * 1.1);
        e_a.state.players[usize::from(h2[0])].y_m = -(hy - 0.5);
        e_a.state.players[usize::from(h2[1])].x_m = -(hx + dir_h * 2.5);
        e_a.state.players[usize::from(h2[1])].y_m = -(hy - 2.0);
        e_a.state.players[usize::from(h2[2])].x_m = dir_h * 3.0;
        e_a.state.players[usize::from(h2[2])].y_m = 4.0;
        e_a.state.players[usize::from(h2[3])].x_m = dir_h * 2.0;
        e_a.state.players[usize::from(h2[3])].y_m = 5.5;
        e_a.state.players[usize::from(h2[4])].x_m = -dir_h * 2.0;
        e_a.state.players[usize::from(h2[4])].y_m = 0.0;
        for i in 0..5 {
            e_a.player_harnesses[i].belief.last_update_tick = 0;
        }
        e_a.update_all_player_beliefs();
        let gb0_r = e_a
            .extract_affordances(0, 1, 0)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::GuardBall)
            .copied()
            .expect("Rotated FCP GuardBall");
        let trap1_r = e_a
            .extract_affordances(1, 1, 0)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::GuardBall)
            .copied()
            .expect("Rotated FCP trap GuardBall");
        assert!((gb0.target_xy[0] + gb0_r.target_xy[0]).abs() < 0.05);
        assert!((gb0.target_xy[1] + gb0_r.target_xy[1]).abs() < 0.05);
        assert!((trap1.target_xy[0] + trap1_r.target_xy[0]).abs() < 0.05);
        assert!((trap1.target_xy[1] + trap1_r.target_xy[1]).abs() < 0.05);
    }

    #[test]
    fn m64_press_public_metric_triggers_press_read_rule() {
        let mut engine = make_live_engine(6402);
        install_read_rule_catalog(&mut engine);
        engine.state.full_court_press[1] = true;
        let press = engine.offensive_read_context(0, 3, 120);
        assert_eq!(press.matched_rules, 1);
        assert!(press.bias.downhill_drive_bias > 0.0);
        assert!(press.bias.short_roll_pass_bias > 0.0);

        engine.state.full_court_press[1] = false;
        let halfcourt = engine.offensive_read_context(0, 3, 120);
        assert_eq!(halfcourt.matched_rules, 0);
    }

    #[test]
    fn m64_pre_inbound_fcp_deploys_defenders_into_backcourt() {
        let mut e = make_live_engine(6403);
        let dir = crate::rules::attack_direction(e.state.quarter, 0);
        let inb_xy = (-dir * (e.geom.half_length_m - 0.1), 1.5);
        let recv_xy = (-dir * (e.geom.half_length_m - 2.2), 1.5);
        // HalfCourt baseline
        e.state.full_court_press[1] = false;
        e.refresh_coach_intents();
        let _ = e.step_inbound_approach_kinematics(0, 1, inb_xy, recv_xy, 4, 0);
        let hc_target_x = e.transient_target_xy[5].0 * dir;

        // FullCourtPress active
        e.state.full_court_press[1] = true;
        e.refresh_coach_intents();
        let _ = e.step_inbound_approach_kinematics(0, 1, inb_xy, recv_xy, 4, 0);
        let fcp_target_x = e.transient_target_xy[5].0 * dir;

        assert!(
            fcp_target_x < hc_target_x - 2.0,
            "Pre-inbound FCP must deploy defender much deeper into opponent backcourt: fcp={fcp_target_x:.2} vs hc={hc_target_x:.2}"
        );
    }

    #[test]
    fn m64_edge_cases_deep_safety_reassignment_and_fanned_press_break_outlets() {
        // (a) Pre-inbound FCP: when pos 4 is matched on inbounder_pos=4, pos 4 must guard inbounder
        // and pos 3 (highest non-inbounder/non-receiver) takes deep safety!
        let mut e = make_live_engine(6404);
        let dir = crate::rules::attack_direction(e.state.quarter, 0);
        let inb_xy = (-dir * (e.geom.half_length_m - 0.1), 1.5);
        let recv_xy = (-dir * (e.geom.half_length_m - 2.2), 1.5);
        e.state.full_court_press[1] = true;
        e.refresh_coach_intents();
        let _ = e.step_inbound_approach_kinematics(0, 1, inb_xy, recv_xy, 4, 0);
        // Defender 4 (slot 9) is matched on inbounder 4 -> stays near baseline inbounder (backcourt), NOT deep safety
        assert!(
            e.transient_target_xy[9].0 * dir < -5.0,
            "Defender matched on inbounder must guard inbounder, got x={}",
            e.transient_target_xy[9].0
        );
        // Defender 3 (slot 8) takes deep safety in frontcourt
        assert!(
            e.transient_target_xy[8].0 * dir > 1.0,
            "Reassigned deep safety (pos 3) must protect frontcourt, got x={}",
            e.transient_target_xy[8].0
        );

        // (b) Non-closest press-break teammates fan out to distinct coordinates (zero collapse)
        e.state.game_phase = crate::enums::GamePhase::LiveBall;
        e.state.ball.ball_state = BallState::Held;
        let h = e.state.team_states[0].active_lineup_slots;
        let a = e.state.team_states[1].active_lineup_slots;
        e.state.players[usize::from(h[0])].x_m = -dir * 9.0;
        e.state.players[usize::from(h[0])].y_m = 3.0;
        e.state.ball.owner_slot = Some(0);
        e.state.ball.position_m = [-dir * 9.0, 3.0, 1.0];
        e.state.players[usize::from(h[1])].x_m = -dir * 6.0;
        e.state.players[usize::from(h[1])].y_m = -2.0;
        e.state.players[usize::from(h[2])].x_m = -dir * 7.5;
        e.state.players[usize::from(h[2])].y_m = 1.0;
        e.state.players[usize::from(h[3])].x_m = -dir * 3.0;
        e.state.players[usize::from(h[3])].y_m = 0.0;
        e.state.players[usize::from(h[4])].x_m = -dir * 9.5;
        e.state.players[usize::from(h[4])].y_m = -4.0;
        e.state.players[usize::from(a[0])].x_m = -dir * 8.0;
        e.state.players[usize::from(a[0])].y_m = 2.6;
        e.state.players[usize::from(a[1])].x_m = -dir * 5.0;
        e.state.players[usize::from(a[1])].y_m = -1.5;
        for i in 1..5 {
            e.player_harnesses[i].belief.last_update_tick = 0;
        }
        e.update_all_player_beliefs();
        let rel1 = e
            .extract_affordances(1, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Relocate)
            .map(|c| c.target_xy)
            .expect("rank 1 press-break Relocate");
        let rel2 = e
            .extract_affordances(2, 0, 1)
            .as_slice()
            .iter()
            .find(|c| c.kind == IntentKind::Relocate)
            .map(|c| c.target_xy)
            .expect("rank 2 press-break Relocate");
        assert!(
            libm::hypot(rel1[0] - rel2[0], rel1[1] - rel2[1]) > 3.0,
            "Press-break Relocate teammates must fan out to distinct spots: {:?} vs {:?}",
            rel1,
            rel2
        );

        // (c) Without close ball pressure in backcourt, normal post-rebound transition must NOT false-trigger middle Cut
        e.state.players[usize::from(a[0])].x_m = -dir * 1.0;
        e.state.players[usize::from(a[0])].y_m = -3.0;
        e.player_harnesses[3].belief.last_update_tick = 0;
        e.update_all_player_beliefs();
        let aff3_calm = e.extract_affordances(3, 0, 1);
        assert!(
            !aff3_calm.as_slice().iter().any(|c| {
                c.kind == IntentKind::Cut
                    && (c.target_xy[0] + dir * 2.4).abs() < 0.35
                    && c.target_xy[1].abs() < 0.35
            }),
            "Normal unpressured backcourt transition must not false-trigger press-break middle Cut"
        );
    }

    #[test]
    fn action_graph_branch_jumps_on_observed_switch_and_terminates_cleanly() {
        use crate::tactical_ir::*;
        let mut engine = make_live_engine(101);
        let make_step = |prim: CompiledCoopPrimitive, default_next: u8, branch: Option<CompiledActionBranch>| {
            let mut branches = [None; MAX_STEP_BRANCHES];
            let branch_count = if let Some(b) = branch {
                branches[0] = Some(b);
                1
            } else {
                0
            };
            CompiledActionStep {
                primitive_count: 1,
                primitives: [Some(prim), None],
                advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 1 },
                default_next,
                branch_count,
                branches,
            }
        };
        let action = CompiledActionTrigger {
            name: crate::PlayId::new("branch_test").expect("id"),
            action_id: 0,
            min_shot_clock_ds: 0,
            step_count: 3,
            steps: [
                Some(make_step(
                    CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 1,
                        side: ScreenDirection::TowardMiddle,
                        roll_bias: 0.5,
                        pop_bias: 0.2,
                        angle_bias_rad: 0.0,
                    },
                    1,
                    Some(CompiledActionBranch {
                        when: BranchCondition::DefenseSwitch,
                        next_step: 2,
                    }),
                )),
                Some(make_step(
                    CompiledCoopPrimitive::OffBallScreen {
                        screener_role: 2,
                        beneficiary_role: 1,
                        style: OffBallScreenStyle::BackScreen,
                    },
                    ACTION_STEP_TERMINAL,
                    None,
                )),
                Some(make_step(
                    CompiledCoopPrimitive::PostSeal {
                        actor_role: 1,
                        target_role: 0,
                    },
                    ACTION_STEP_TERMINAL,
                    None,
                )),
                None,
                None,
                None,
            ],
        };
        let profile = CompiledSituationalProfile {
            situation: GameSituation::RegularHalfcourt,
            spacing_id: 0,
            action_weights: vec![(0, 1.0)],
            read_rule_set_id: 0,
            matchup_hunt: None,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: 160,
                crash_offensive_rebounders: 1,
            },
        };
        let team0 = CompiledTeamGameplan {
            team_id: 0,
            role_defs: vec![],
            situational_profiles: vec![profile],
            defense_gameplan_id: 0,
            defense_situational_overrides: vec![],
            rotation_script: Default::default(),
        };
        let spacing = CompiledSpacingTopology {
            topology_id: 0,
            anchors: [CompiledSpacingAnchor {
                dist_rim_m: 7.2,
                angle_rad: 0.0,
                side_policy: SidePolicy::Center,
                float_radius_m: 0.7,
                role_id: 0,
            }; 5],
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        };
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![action],
            read_rule_sets: vec![CompiledOffensiveReadRuleSet {
                read_rule_set_id: 0,
                rules: vec![],
            }],
            team_gameplans: vec![team0],
            role_names: vec!["handler".into(), "roller".into(), "shooter".into()],
        });
        engine.state.ball.owner_slot = Some(0);
        engine.state.active_play_id[0] = crate::PlayId::new("branch_test").expect("id");
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.intent.observed_coverage[0] = 2; // Observed Switch

        // Tick 1: Step 0 advances -> matches DefenseSwitch -> jumps directly to Step 2 (PostSeal), skipping Step 1!
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 2);
        let step2 = engine.active_action_step(0).expect("step 2 active");
        assert!(matches!(
            step2.primitives[0],
            Some(CompiledCoopPrimitive::PostSeal { .. })
        ));

        // Tick 2: Step 2 is terminal -> completes cleanly (play_phase_idx == step_count == 3)
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 3);
        assert!(engine.active_action_step(0).is_none());
    }

    #[test]
    fn action_graph_terminal_triggers_real_chain_action_flow() {
        use crate::config_ir::PredicateExpr;
        use crate::tactical_ir::*;
        let mut engine = make_live_engine(102);
        let make_single_action = |name: &str, id: u16, prim: CompiledCoopPrimitive| CompiledActionTrigger {
            name: crate::PlayId::new(name).expect("id"),
            action_id: id,
            min_shot_clock_ds: 60,
            step_count: 1,
            steps: [
                Some(CompiledActionStep {
                    primitive_count: 1,
                    primitives: [Some(prim), None],
                    advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 1 },
                    default_next: ACTION_STEP_TERMINAL,
                    branch_count: 0,
                    branches: [None; MAX_STEP_BRANCHES],
                }),
                None,
                None,
                None,
                None,
                None,
            ],
        };
        let a0 = make_single_action(
            "first_action",
            0,
            CompiledCoopPrimitive::Dho {
                handler_role: 0,
                receiver_role: 1,
                fake_keep: false,
            },
        );
        let a1 = make_single_action(
            "chained_follow_up",
            1,
            CompiledCoopPrimitive::GhostSlip {
                actor_role: 1,
                beneficiary_role: 0,
                pop_bias: 0.7,
            },
        );
        let chain_rule = CompiledOffensiveReadRule {
            predicates: vec![PredicateExpr::Cmp {
                subject: 4,
                metric_key: 55, // shot_clock_ds >= 80
                op: 2,
                val: 80.0,
            }],
            utility_biases: OffensiveUtilityBias {
                pullup_3_bias: 0.0,
                downhill_drive_bias: 0.0,
                short_roll_pass_bias: 0.0,
                pop_out_bias: 0.0,
                post_punish_bias: 0.0,
                weakside_cut_bias: 0.0,
                swing_reset_bias: 0.0,
            },
            chain_action: Some(1),
        };
        let profile = CompiledSituationalProfile {
            situation: GameSituation::RegularHalfcourt,
            spacing_id: 0,
            action_weights: vec![(0, 1.0), (1, 0.5)],
            read_rule_set_id: 0,
            matchup_hunt: None,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: 160,
                crash_offensive_rebounders: 1,
            },
        };
        let team0 = CompiledTeamGameplan {
            team_id: 0,
            role_defs: vec![],
            situational_profiles: vec![profile],
            defense_gameplan_id: 0,
            defense_situational_overrides: vec![],
            rotation_script: Default::default(),
        };
        let spacing = CompiledSpacingTopology {
            topology_id: 0,
            anchors: [CompiledSpacingAnchor {
                dist_rim_m: 7.2,
                angle_rad: 0.0,
                side_policy: SidePolicy::Center,
                float_radius_m: 0.7,
                role_id: 0,
            }; 5],
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        };
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![a0, a1],
            read_rule_sets: vec![CompiledOffensiveReadRuleSet {
                read_rule_set_id: 0,
                rules: vec![chain_rule],
            }],
            team_gameplans: vec![team0],
            role_names: vec!["handler".into(), "wing".into()],
        });
        engine.state.ball.owner_slot = Some(0);
        let h0 = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.players[h0].x_m = 6.0;
        engine.state.players[h0].y_m = 0.0;
        engine.state.shot_clock_ds = Some(140);
        engine.state.active_play_id[0] = crate::PlayId::new("first_action").expect("id");
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        // Tick 1: first_action completes terminal step -> real chain_action switches active_play_id to chained_follow_up at step 0!
        engine.step_tactical_action(0);
        assert_eq!(
            engine.state.active_play_id[0].as_str(),
            "chained_follow_up",
            "Completed action with >= 8s shot clock must flow into chained_action_id"
        );
        assert_eq!(engine.state.play_phase_idx[0], 0);
        assert!(matches!(
            engine.active_action_step(0).and_then(|s| s.primitives[0]),
            Some(CompiledCoopPrimitive::GhostSlip { .. })
        ));
    }
}

#[cfg(test)]
pub(in crate::engine) fn make_test_engine_for_coach(seed: u64) -> crate::engine::SimulationEngine {
    wave3_tests::make_live_engine(seed)
}
