//! L3 — 全新统一球员认知引擎（Emergence v2 全量重构）。
//!
//! 架构范式：`球员 = PlayerHarness（有状态外壳）+ DecisionPolicy（默认 0-alloc 效用快路径，可选 DecisionRouter 外部钩子）`。
//! 每拍驱动全部 10 名球员运行单一流水线：`Perception → Affordance → Policy → Motor`。

pub mod affordance;
pub mod harness;
pub mod motor;
pub mod perception;
pub mod policy;

use crate::engine::SimulationEngine;

pub use harness::{
    abort_flags, ActiveIntent, BallBelief, BeliefSlot, GameMemory, IntentKind, MotorCommand,
    PlayerHarness, SpeedMode, WorldBelief, PLAYER_HARNESS_TAG,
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
            if h.intent.kind.is_movement_target_intent()
                && !h.intent.arrived_signaled
                && h.intent.elapsed_ticks >= 1
                && h.belief.actors[slot].active
            {
                let my_xy = h.belief.actors[slot].pos_xy;
                let txy = h.intent.target_xy;
                if libm::hypot(txy[0] - my_xy[0], txy[1] - my_xy[1]) <= 0.45 {
                    self.player_harnesses[slot].intent.arrived_signaled = true;
                    // 上升沿首次抵达目标点：严格通过 abort_mask 门控触发 ARRIVED_TARGET
                    self.interrupt_harness_slot_on_world_event(slot, abort_flags::ARRIVED_TARGET);
                }
            }
        }
        let active_handler_slot = if self.state.ball_in_frontcourt {
            self.state
                .ball
                .owner_slot
                .map(usize::from)
                .filter(|&s| s < 10 && s / 5 == off_idx)
        } else {
            None
        };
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
                let lane_open_now =
                    !nearest_d.is_finite() || def_navigating_screen || nearest_d > 1.85 || lane_align < 0.25;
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

        // Stage 2 & 3: 逐槽位提取真实篮球机会（Affordance）并经统一策略层裁决 ActiveIntent
        for slot in 0..10 {
            self.decide_player_intent(slot, off_idx, def_idx);
        }

        // Stage 4: 将全部 10 名球员唯一的 ActiveIntent 转译为单一 MotorCommand（供 L1 运动学消费）
        self.translate_all_intents_to_motor(off_idx, def_idx);
    }

    /// 新回合开始时重置场上 10 名球员的瞬态意图与运动指令（保留跨回合 `GameMemory`）。
    pub(in crate::engine) fn reset_harnesses_for_new_possession(&mut self) {
        let poss_id = self.state.possession_id;
        let tick = self.state.sim_tick;
        for h in &mut self.player_harnesses {
            h.reset_for_new_possession(poss_id, tick);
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

    fn make_live_engine(seed: u64) -> SimulationEngine {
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
        engine.state.ball.position_m = [7.5, 2.0, 1.4];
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
            arrived_signaled: false,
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
                engine.player_harnesses[slot].belief.last_update_tick,
                10,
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
            arrived_signaled: false,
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
        let off_pos = [(6.0, 0.0), (7.5, 2.0), (10.0, -4.0), (9.0, 4.0), (11.0, 0.0)];
        let def_pos = [(6.6, 0.0), (8.0, 2.0), (10.5, -3.8), (9.5, 3.8), (11.2, 0.2)];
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
            arrived_signaled: false,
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
            arrived_signaled: false,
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
            arrived_signaled: false,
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
            arrived_signaled: false,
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
            arrived_signaled: false,
        };

        engine.translate_all_intents_to_motor(0, 1);

        // 验证 SwitchAssign 原子双向同步（pos_idx < other_def 与 pos_idx > other_def 两种顺序完全对称）
        let m = engine.state.defense_plans[1].matchups();
        assert_eq!(m[0], 1, "def 0 must now guard off 1");
        assert_eq!(m[1], 0, "def 1 must now guard off 0 without same-tick ping-pong");
        assert_eq!(m[4], 3, "def 4 must now guard off 3");
        assert_eq!(m[3], 4, "def 3 must now guard off 4");
        for (other_slot, expected_off_slot, expected_xy) in [
            (6usize, 0u8, [6.0, 0.0]),
            (8usize, 4u8, [11.0, 0.0]),
        ] {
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
            assert_eq!(
                oh.motor.action_override, None,
                "other_def slot {other_slot} stale action_override must be cleared"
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
}
