//! L2 传球飞行、传球路线抢断/拨球干扰与接球/散球结算。

use crate::config_ir::AttrIdx;
use crate::engine::{frames::footwork_for_catch, SimulationEngine};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::canonical_actor_id;
use crate::rules::{compute_shot_clock_reset, set_clocks_exact_ds, ShotClockScenario};
use crate::{enums::*, events::*, state::*};

/// 传球落空后的散球速度（m/s）：水平方向保留传球方向但大幅降速，竖直方向下落到地面
/// 由地面物理（恢复系数 / 切向保留 / 滚动减速）接管。
const LOOSE_PASS_SPEED_M_S: f64 = 4.8;

/// L2/L3 SSOT nominal chest-pass release speed (m/s) from `PassAccuracy` and `Strength`.
#[inline]
pub(in crate::engine) fn estimate_pass_speed_mps(pass_accuracy: u8, strength: u8) -> f64 {
    let pass_skill = (0.65 * f64::from(pass_accuracy) + 0.35 * f64::from(strength)) / 99.0;
    14.0 * (0.88 + 0.24 * pass_skill)
}

/// L2/L3 SSOT lead-distance attenuation factor for long/cross-court passes.
#[inline]
pub(in crate::engine) fn pass_lead_dist_decay(raw_pass_dist: f64) -> f64 {
    (1.0 - ((raw_pass_dist - 8.5).max(0.0) / 14.0) * 0.55).clamp(0.45, 1.0)
}

/// L2/L3 SSOT 3D pass interception probability evaluated directly via `physics::pass::interception_sample`
/// and `resolve::compute_pass_intercept_prob` (height-band + reach + facing-cone + flight closeout).
#[allow(clippy::too_many_arguments)]
#[inline]
pub(in crate::engine) fn eval_pass_interception_prob(
    pass_kind: PassKind,
    pass_snap: &crate::CompiledPlayerSnapshot,
    def_lineup_slots: &[u8; 5],
    def_roster: &[crate::CompiledPlayerSnapshot],
    belief: &crate::engine::l3_cognition::harness::WorldBelief,
    def_idx: usize,
    start_xy: [f64; 2],
    target_xy: [f64; 2],
    pass_dist: f64,
    duration_s: f64,
    tunables: &crate::EngineTunables,
) -> f32 {
    let start_z = (pass_snap.physical.height_cm * 0.01 * 0.72).clamp(1.25, 1.65);
    let target_z = 1.35;
    let base_span = crate::physics::pass::PassSpan {
        kind: pass_kind as u8,
        start: [start_xy[0], start_xy[1], start_z],
        target: [target_xy[0], target_xy[1], target_z],
        duration_s: duration_s.max(0.15),
        fraction_start: 0.04,
        fraction_end: 0.96,
    };
    let cone_cos = libm::cos(tunables.physics.pass_intercept_cone_rad);
    let flight_ticks = ((duration_s * 10.0).round() as u16).clamp(2, 6);
    let scale = 1.0 / f64::from(flight_ticks);
    let mut survival = 1.0_f64;

    let dx_pass = target_xy[0] - start_xy[0];
    let dy_pass = target_xy[1] - start_xy[1];
    let inv_d = 1.0 / pass_dist.max(1.0e-6);
    let ux = dx_pass * inv_d;
    let uy = dy_pass * inv_d;

    for (d_pos, &dr) in def_lineup_slots.iter().enumerate() {
        let d_slot = def_idx * 5 + d_pos;
        let ds = &belief.actors[d_slot];
        if !ds.active || dr == ROSTER_IDX_NONE {
            continue;
        }
        let Some(def_snap) = def_roster.get(usize::from(dr) % 15) else {
            continue;
        };
        let reach_m = def_snap.physical.reach_radius_m();
        let hand_z = def_snap.physical.standing_reach_cm * 0.01 + ds.z_m.max(0.0);
        let base_z = (ds.z_m + 0.55).max(0.55);

        // 沿传球线段投影预测防守人在飞行时间窗口内的横移断球步幅（扣除 0.22s 反应延迟；
        // 高吊传球滞空时间长，接球点附近协防人可多跨出最多 1.8m 扑抢落点）
        let vx = ds.pos_xy[0] - start_xy[0];
        let vy = ds.pos_xy[1] - start_xy[1];
        let proj = (vx * ux + vy * uy).clamp(0.0, pass_dist);
        let seg_x = start_xy[0] + ux * proj;
        let seg_y = start_xy[1] + uy * proj;
        let to_seg_x = seg_x - ds.pos_xy[0];
        let to_seg_y = seg_y - ds.pos_xy[1];
        let to_seg_d = libm::hypot(to_seg_x, to_seg_y);
        let t_at_proj = (proj * inv_d) * duration_s;
        let dt_react = (t_at_proj - 0.22).max(0.0);
        let close_spd =
            crate::engine::l1_physics::kinematics::defender_closeout_speed_mps(tunables, def_snap)
                * 0.65;
        let max_step = if pass_kind == PassKind::Lob {
            1.80
        } else {
            1.05
        };
        let step = (close_spd * dt_react).min(max_step).min(to_seg_d);
        let (pred_x, pred_y) = if to_seg_d > 1.0e-4 && step > 0.0 {
            (
                ds.pos_xy[0] + (to_seg_x / to_seg_d) * step,
                ds.pos_xy[1] + (to_seg_y / to_seg_d) * step,
            )
        } else {
            (ds.pos_xy[0], ds.pos_xy[1])
        };

        let frac_proj = (proj * inv_d).clamp(0.04, 0.96);
        let half_w = ((reach_m + 0.50) * inv_d).clamp(0.06, 0.28);
        let local_span = crate::physics::pass::PassSpan {
            fraction_start: (frac_proj - half_w).max(0.04),
            fraction_end: (frac_proj + half_w).min(0.96),
            ..base_span
        };
        if let Some((d_seg, _pt, _frac)) = crate::physics::pass::interception_sample(
            (pred_x, pred_y),
            ds.facing_rad,
            base_z,
            hand_z + 0.14,
            reach_m + 0.24,
            cone_cos,
            local_span,
        ) {
            // 与 L2 逐拍断球/拨球判定对齐：拨球在真实引擎中大概率造成散球失误
            let (p_clean, p_defl) = crate::resolve::compute_pass_intercept_prob(
                pass_snap,
                def_snap,
                (d_seg * 0.72).min(reach_m),
                reach_m,
                tunables,
            );
            let pt_clean = (p_clean * scale * 14.0).min(0.42);
            let pt_defl = (p_defl * scale * 16.0).min(0.44);
            let pass_spd = (pass_dist / duration_s.max(0.15)).max(4.0);
            let exposure_ticks = ((2.2 * (reach_m + 0.24) / pass_spd) * 10.0).clamp(1.6, 4.0);
            let p_tick = (pt_clean + pt_defl * 0.88).clamp(0.0, 0.72);
            survival *= libm::pow(1.0 - p_tick, exposure_ticks);
        }
    }

    // 高吊长传滞空期接球人位移/脱手风险（L2 实际存在 will_bobble 与落点偏离失误）
    let lob_hang_risk = if pass_kind == PassKind::Lob {
        ((duration_s - 0.65).max(0.0) * 0.16).min(0.16)
    } else {
        0.0
    };
    let base_dist_risk =
        (pass_dist * 0.008 + (pass_dist - 9.0).max(0.0) * 0.022 + lob_hang_risk).min(0.36);
    let total_risk = (1.0 - survival) + base_dist_risk * survival;
    total_risk.clamp(0.015, 0.75) as f32
}

fn loose_pass_velocity(velocity: [f64; 3]) -> [f64; 3] {
    let horizontal = libm::hypot(velocity[0], velocity[1]);
    let scale = if horizontal > 1.0e-6 {
        (LOOSE_PASS_SPEED_M_S / horizontal).min(1.0)
    } else {
        0.0
    };
    [velocity[0] * scale, velocity[1] * scale, -1.0]
}

pub(in crate::engine) struct PassCorridorContext {
    pub pass: PassFlightContext,
    pub pass_team: usize,
    pub def_idx: usize,
    pub off_side: CommandSide,
    pub def_side: CommandSide,
    pub pass_r: RosterIdx,
    pub recv_r: RosterIdx,
    pub frac: f64,
}

struct PassArrivalContext {
    pass: PassFlightContext,
    recv_team: usize,
    off_idx: usize,
    def_idx: usize,
    off_side: CommandSide,
    off_attack_dir: f64,
    recv_r: RosterIdx,
    pass_r: RosterIdx,
    prev_pos: [f64; 3],
    new_pos: [f64; 3],
    counting_backcourt: bool,
}

impl SimulationEngine {
    /// Receiver pre-catch scan while a pass is in flight: measures nearest defender distance
    /// and radial closing speed so a clean open read opens the decision window immediately on catch.
    fn update_pre_catch_scan(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        recv_r: RosterIdx,
        pass: &PassFlightContext,
        off_attack_dir: f64,
    ) {
        let rp = &self.state.players[usize::from(recv_r)];
        let (rx, ry, rvx, rvy) = (rp.x_m, rp.y_m, rp.vx_m_s, rp.vy_m_s);
        let mut min_def_d = 9.0_f64;
        let mut closing_speed = 0.0_f64;
        for &dr in &self.state.team_states[def_idx].active_lineup_slots {
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let dp = &self.state.players[usize::from(dr)];
            let dx = rx - dp.x_m;
            let dy = ry - dp.y_m;
            let d = libm::hypot(dx, dy);
            if d < min_def_d {
                min_def_d = d;
                closing_speed = if d > 1.0e-4 {
                    ((dp.vx_m_s - rvx) * dx + (dp.vy_m_s - rvy) * dy) / d
                } else {
                    0.0
                };
            }
        }
        let rem_ticks = pass.total_flight_ticks.saturating_sub(pass.ticks_elapsed);
        let rem_s = f64::from(rem_ticks) * 0.1;
        let projected_sep = min_def_d - closing_speed.max(0.0) * rem_s;
        let in_frontcourt =
            rx * off_attack_dir > 0.9 || pass.target_pos_m[0] * off_attack_dir > 0.9;
        let dist_rim = self.geom.dist_to_rim(rx, ry, off_attack_dir);
        let open_read = in_frontcourt
            && dist_rim <= 9.2
            && (min_def_d >= 2.6 || (min_def_d >= 2.0 && projected_sep >= 1.65));
        let nearest_def_cm = (min_def_d * 100.0).round().clamp(0.0, f64::from(u16::MAX)) as u16;
        let closing_speed_cm_s = (closing_speed * 100.0)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX))
            as i16;
        self.intent.pre_catch_scan[off_idx] = Some(crate::intent_state::PreCatchScan {
            possession_id: self.state.possession_id,
            receiver_roster: recv_r,
            scan_tick: self.state.sim_tick,
            nearest_def_cm,
            closing_speed_cm_s,
            open_read,
        });
    }

    pub(in crate::engine) fn step_live_ball_pass_flight(
        &mut self,
        mut pass: PassFlightContext,
    ) -> Result<(), RngBudgetExceeded> {
        pass.ticks_elapsed += 1;
        let pass_team = pass.passer_slot.team_index();
        let recv_team = pass.target_slot.team_index();
        let recv_r =
            self.state.team_states[recv_team].active_lineup_slots[pass.target_slot.lineup_pos()];
        let pass_r =
            self.state.team_states[pass_team].active_lineup_slots[pass.passer_slot.lineup_pos()];

        let off_side = self.state.possession_side.unwrap_or(if pass_team == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        });
        let off_idx = off_side.team_index().unwrap_or(pass_team);
        let def_idx = 1 - off_idx;
        let def_side = off_side.opponent();
        let off_attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        // A pass consumes time, but not an action/arrival gate until control exists.
        self.tick_live_transition_window(off_idx);
        if recv_r != ROSTER_IDX_NONE && recv_team == off_idx {
            self.update_pre_catch_scan(off_idx, def_idx, recv_r, &pass, off_attack_dir);
        }

        let prev_pos = self.state.ball.position_m;
        // 落点跟随接球人的预测位置：接球人的速度在飞行期间会变化，出手瞬间锁定的落点
        // 会与之错开 1–3 m（实测每场约 60 次落空，进而伪造出额外出手与篮板）。
        let duration_s = f64::from(pass.total_flight_ticks.max(1)) * 0.1;
        let frac = ((pass.ticks_elapsed as f64) / (pass.total_flight_ticks.max(1) as f64)).min(1.0);
        let new_pos = crate::physics::pass::position_at(
            pass.pass_kind,
            pass.start_pos_m,
            pass.target_pos_m,
            frac,
            duration_s,
        );
        self.state.ball.position_m = new_pos;
        self.state.ball.velocity_m_s = core::array::from_fn(|i| 10.0 * (new_pos[i] - prev_pos[i]));
        // Frontcourt control is established only upon touch/catch in the frontcourt
        // (see catch branch below), not while an airborne pass grazes the midcourt line.
        let counting_backcourt = !self.state.ball_in_frontcourt;
        if counting_backcourt
            && pass.ticks_elapsed < pass.total_flight_ticks
            && self.advance_backcourt_count(off_side, pass_r)
        {
            return Ok(());
        }

        // Per-tick Stage 5 passing corridor check sorted by canonical defender ID
        if pass.ticks_elapsed >= 1
            && self.evaluate_pass_corridor_interference(PassCorridorContext {
                pass,
                pass_team,
                def_idx,
                off_side,
                def_side,
                pass_r,
                recv_r,
                frac,
            })?
        {
            return Ok(());
        }

        let early_catch_pos = if pass.ticks_elapsed < pass.total_flight_ticks
            && pass.pass_kind != crate::physics::pass::HANDOFF
            && recv_r != ROSTER_IDX_NONE
        {
            let receiver = &self.state.players[usize::from(recv_r)];
            let snap = &self.teams[recv_team].players[usize::from(recv_r) % 15];
            let fraction_start = (f64::from(pass.ticks_elapsed.saturating_sub(1))
                / f64::from(pass.total_flight_ticks.max(1)))
            .min(1.0);
            let span = crate::physics::pass::PassSpan {
                kind: pass.pass_kind,
                start: pass.start_pos_m,
                target: pass.target_pos_m,
                duration_s,
                fraction_start,
                fraction_end: frac,
            };
            let dist_to_end = libm::hypot(
                receiver.x_m - pass.target_pos_m[0],
                receiver.y_m - pass.target_pos_m[1],
            );
            // 仅当接球人主动迎出落点去截球时才触发提前接球；若已站在预定落点等待，则自然在到达拍完成接球。
            if dist_to_end > 0.35 {
                let min_frac = if pass.pass_kind == crate::physics::pass::BOUNCE {
                    crate::physics::pass::BOUNCE_TIME_FRACTION + 0.04
                } else {
                    0.50
                };
                crate::physics::pass::receiver_early_catch_sample(
                    (receiver.x_m, receiver.y_m),
                    0.45,
                    snap.physical.standing_reach_cm * 0.01 + receiver.z_m + 0.14,
                    snap.physical.reach_radius_m() * 0.85,
                    min_frac,
                    span,
                )
                .map(|(pt, _)| pt)
            } else {
                None
            }
        } else {
            None
        };

        if pass.ticks_elapsed >= pass.total_flight_ticks || early_catch_pos.is_some() {
            let arrival_pos = early_catch_pos.unwrap_or(new_pos);
            self.state.ball.position_m = arrival_pos;
            if self.resolve_pass_arrival(PassArrivalContext {
                pass,
                recv_team,
                off_idx,
                def_idx,
                off_side,
                off_attack_dir,
                recv_r,
                pass_r,
                prev_pos,
                new_pos: arrival_pos,
                counting_backcourt,
            })? {
                return Ok(());
            }
        } else {
            self.state.ball.pass_ctx = Some(pass);
        }
        // 仅当传球仍在飞行时执行 L3 认知；若本拍已完成接球（owner_slot.is_some()），本拍不再二次覆写接球人的 Catch 状态
        if self.state.ball.pass_ctx.is_some() && self.state.ball.owner_slot.is_none() {
            self.step_l3_cognition(off_idx, def_idx);
        }
        let _ = self.step_player_kinematics_and_ccd(off_idx, def_idx)?;
        if let Some(new_os) = self.state.ball.owner_slot {
            let no_idx = (new_os as usize) / 5;
            let nr = self.state.team_states[no_idx].active_lineup_slots[(new_os as usize) % 5];
            if nr != ROSTER_IDX_NONE {
                let (nx, ny, nz, n_oob) = {
                    let np = &self.state.players[nr as usize];
                    (np.x_m, np.y_m, np.z_m, np.oob_reentry_pending)
                };
                if nz <= 0.02 && (self.geom.is_out_of_bounds(nx, ny) || n_oob) {
                    self.trigger_oob_violation(nx, ny, Some(new_os), off_side, false, false);
                    return Ok(());
                }
                if self.state.ball_in_frontcourt && (nx * off_attack_dir) < -0.10 && nz <= 0.02 {
                    self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, nr);
                    return Ok(());
                }
            }
        }
        self.check_paint_clocks(off_side);
        Ok(())
    }

    pub(in crate::engine) fn evaluate_pass_corridor_interference(
        &mut self,
        ctx: PassCorridorContext,
    ) -> Result<bool, RngBudgetExceeded> {
        let PassCorridorContext {
            pass,
            pass_team,
            def_idx,
            off_side,
            def_side,
            pass_r,
            recv_r,
            frac,
        } = ctx;
        let pass_rank = (pass_r as usize).saturating_sub(pass_team * 15);
        if let Some(pass_snap) = self.teams[pass_team].players.get(pass_rank) {
            let mut def_list: [(u8, u8, u8); 5] = [(0xFF, 0xFF, 0); 5];
            let mut dn = 0usize;
            for p_pos in 0..5 {
                let ds = (def_idx * 5 + p_pos) as u8;
                let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if dr != ROSTER_IDX_NONE {
                    let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                    let d_cid = canonical_actor_id(self.canonical_team_ids[def_idx], d_rank);
                    def_list[dn] = (ds, dr, d_cid);
                    dn += 1;
                }
            }
            if dn > 1 {
                def_list[..dn].sort_by_key(|x| x.2);
            }
            for &(d_slot, dr, d_cid) in &def_list[..dn] {
                let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                let Some(def_snap) = self.teams[def_idx].players.get(d_rank) else {
                    continue;
                };
                let dp = &self.state.players[usize::from(dr)];
                let (dp_x, dp_y, dp_z) = (dp.x_m, dp.y_m, dp.z_m);
                let reach_m = def_snap.physical.reach_radius_m();
                let hand_z = def_snap.physical.standing_reach_cm * 0.01 + dp_z;
                let base_z = if dp_z > 0.02 { dp_z + 0.65 } else { 0.65 };
                let fraction_start = (f64::from(pass.ticks_elapsed.saturating_sub(1))
                    / f64::from(pass.total_flight_ticks.max(1)))
                .min(1.0);
                let span = crate::physics::pass::PassSpan {
                    kind: pass.pass_kind,
                    start: pass.start_pos_m,
                    target: pass.target_pos_m,
                    duration_s: f64::from(pass.total_flight_ticks.max(1)) * 0.1,
                    fraction_start,
                    fraction_end: frac,
                };
                let best_reach_sample = crate::physics::pass::interception_sample(
                    (dp_x, dp_y),
                    dp.facing_rad,
                    base_z,
                    hand_z + 0.14,
                    reach_m,
                    libm::cos(self.tunables.physics.pass_intercept_cone_rad),
                    span,
                );
                let kick_sample =
                    crate::physics::pass::kick_sample((dp_x, dp_y), dp_z <= 0.02, span);
                let can_reach = best_reach_sample.is_some();
                let can_kick = kick_sample.is_some();
                if can_reach || can_kick {
                    let (d_seg, contact_point, contact_fraction) =
                        match (best_reach_sample, kick_sample) {
                            (Some(sample), _) => (sample.0, sample.1, sample.2),
                            (None, Some(sample)) => (0.38, sample.0, sample.1),
                            (None, None) => {
                                unreachable!("reachable or kickable pass requires a contact sample")
                            }
                        };
                    let (p_clean, p_defl) = crate::resolve::compute_pass_intercept_prob(
                        pass_snap,
                        def_snap,
                        d_seg,
                        reach_m,
                        &self.tunables,
                    );
                    // 物理暴露时间：防守人仅在球穿越其臂展窗口的 2..6 拍内可触球，不因长传总飞行拍数长而反比例稀释断球率；
                    // 贴身手递手（HANDOFF）在持球人躯干护球屏蔽下完成，仅允许实质挤入交接中缝（d_seg < 0.55 * reach_m）的防守人产生有限干扰。
                    let is_handoff = pass.pass_kind == crate::physics::pass::HANDOFF;
                    let handoff_penetrated = !is_handoff || d_seg < 0.55 * reach_m;
                    let scale = 1.0 / (pass.total_flight_ticks.clamp(2, 6) as f64);
                    let (clean_mult, clean_cap, defl_mult, defl_cap) = if is_handoff {
                        (14.0 * 0.35, 0.14, 16.0 * 0.35, 0.18)
                    } else {
                        (14.0, 0.42, 16.0, 0.44)
                    };
                    let pt_clean = if can_reach && handoff_penetrated {
                        (p_clean * scale * clean_mult).min(clean_cap)
                    } else {
                        0.0
                    };
                    let pt_defl = if can_reach && handoff_penetrated {
                        (p_defl * scale * defl_mult).min(defl_cap)
                    } else {
                        0.0
                    };
                    let u_st = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::StealRoll,
                    )?;
                    if u_st < pt_clean {
                        // The interceptor becomes the offense: its own attack direction.
                        let int_attack_dir =
                            crate::rules::attack_direction(self.state.quarter, def_idx);
                        self.push_event(GameRecordEventPayload::PassIntercepted {
                            passer_roster_idx: pass_r,
                            stealer_roster_idx: dr,
                            is_deflection_loose: 0,
                        });
                        self.push_event(GameRecordEventPayload::TurnoverCommitted {
                            offender_roster_idx: pass_r,
                            team_side: pass_team as u8,
                            turnover_rule_code: RuleCode::NONE as u16,
                            stealer_roster_idx: dr,
                            is_live_steal: 1,
                        });
                        self.state.possession_side = Some(def_side);
                        self.record_defense_possession_outcome(def_idx, pass_team, 0);
                        self.reset_possession_epoch();
                        let sc = compute_shot_clock_reset(
                            ShotClockScenario::LiveStealOrDefRebound,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        let gc_ds = self.state.game_clock_ds;
                        set_clocks_exact_ds(&mut self.state, gc_ds, sc);
                        self.state.shot_clock_running = sc.is_some();
                        self.state.ball.ball_state = BallState::Held;
                        self.state.ball.owner_slot = Some(d_slot);
                        self.state.ball.last_touched_by_slot = Some(d_slot);
                        self.state.ball.last_team_control_side = Some(def_side);
                        let (ix, iy) = {
                            let ip = &mut self.state.players[dr as usize];
                            ip.action_state = PlayerActionState::Catch;
                            ip.action_timer_ds = 4;
                            ip.feet_set_ticks = 0;
                            ip.dribbles_since_catch = 0;
                            ip.dribble_cycle_ds = 0;
                            ip.dribble_hand = 0;
                            ip.dribble_switch_ticks = 0;
                            ip.caught_ball_inside_ldb =
                                self.geom.is_in_ldb(ip.x_m, ip.y_m, int_attack_dir);
                            ip.footwork = footwork_for_catch(
                                ip.z_m > 0.02 || ip.vz_m_s > 0.0,
                                self.state.sim_tick,
                                self.state.game_clock_ds,
                            );
                            (ip.x_m, ip.y_m)
                        };
                        self.state.ball.position_m = [ix, iy, 1.25];
                        self.state.ball_in_frontcourt = self.player_control_is_in_frontcourt(
                            def_idx,
                            dr,
                            ix + libm::cos(self.state.players[dr as usize].facing_rad) * 0.28,
                        );
                        self.state.backcourt_8s_timer_ds = 0;
                        // StartPlay reads the catch and the new clock before the
                        // ensuing movement and its out-of-bounds check.
                        self.start_offensive_possession(def_idx, false, true);
                        self.interrupt_harnesses_on_world_event(
                            crate::engine::l3_cognition::harness::abort_flags::POSSESSION_CHANGED
                                | crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED,
                        );
                        self.step_l3_cognition(def_idx, 1 - def_idx);
                        let _ = self.step_player_kinematics_and_ccd(def_idx, 1 - def_idx)?;
                        let (ix2, iy2, iz2, ioob) = {
                            let ip = &self.state.players[dr as usize];
                            (ip.x_m, ip.y_m, ip.z_m, ip.oob_reentry_pending)
                        };
                        if iz2 <= 0.02 && (self.geom.is_out_of_bounds(ix2, iy2) || ioob) {
                            self.trigger_oob_violation(
                                ix2,
                                iy2,
                                Some(d_slot),
                                def_side,
                                false,
                                false,
                            );
                            return Ok(true);
                        }
                        self.push_event(GameRecordEventPayload::PossessionEstablished {
                            possession_id: self.state.possession_id,
                            side: def_idx as u8,
                            handler_roster_idx: dr,
                            trigger_kind: 3,
                            new_shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
                        });
                        return Ok(true);
                    } else if u_st < pt_clean + pt_defl {
                        // Deflected pass -> loose ball scramble (can be recovered or go out of bounds!)
                        let defender_velocity = [dp.vx_m_s, dp.vy_m_s, dp.vz_m_s];
                        let hand_z = def_snap.physical.standing_reach_cm * 0.01 + dp_z;
                        let normal = [
                            contact_point[0] - dp_x,
                            contact_point[1] - dp_y,
                            contact_point[2] - hand_z,
                        ];
                        let deflected_velocity = crate::physics::pass::deflect_velocity(
                            crate::physics::pass::velocity(
                                pass.pass_kind,
                                pass.start_pos_m,
                                pass.target_pos_m,
                                contact_fraction,
                                f64::from(pass.total_flight_ticks.max(1)) * 0.1,
                            ),
                            defender_velocity,
                            normal,
                        );
                        self.push_event(GameRecordEventPayload::PassIntercepted {
                            passer_roster_idx: pass_r,
                            stealer_roster_idx: dr,
                            is_deflection_loose: 1,
                        });
                        self.intent.pre_catch_scan[pass_team] = None;
                        self.state.ball.ball_state = BallState::Loose;
                        self.state.ball.owner_slot = None;
                        self.state.ball.last_touched_by_slot = Some(d_slot);
                        self.state.ball.last_passer_roster_idx = None;
                        self.state.ball.position_m = contact_point;
                        self.state.ball.velocity_m_s = deflected_velocity;
                        self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                            prior_offense: off_side,
                            passer_roster_idx: pass_r,
                        });
                        self.intent.loose_pass_target =
                            Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
                        self.state.game_phase = GamePhase::ReboundScramble;
                        self.state.scramble_ticks = 0;
                        self.interrupt_harnesses_on_world_event(
                            crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                                | crate::engine::l3_cognition::harness::abort_flags::PASS_IN_FLIGHT,
                        );
                        return Ok(true);
                    } else if can_kick && u_st < pt_clean + pt_defl + 0.045 {
                        // Kicked ball violation: defense intentionally kicks low pass
                        self.intent.pre_catch_scan[pass_team] = None;
                        self.state.oob_spot_xy = [contact_point[0], contact_point[1]];
                        self.state.oob_is_endline = false;
                        self.push_event(GameRecordEventPayload::ViolationTriggered {
                            offender_roster_idx: dr,
                            team_side: def_side as u8,
                            rule_code: RuleCode::VIO_KICKED_BALL as u16,
                            footwork: self.footwork_telemetry_for(dr),
                        });
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let restart_sc = compute_shot_clock_reset(
                            if self.state.ball_in_frontcourt {
                                ShotClockScenario::OffenseFrontcourtNonShotDefFoul
                            } else {
                                ShotClockScenario::OffenseBackcourtRetain {
                                    is_foul_or_kick: true,
                                }
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::VIO_KICKED_BALL,
                            offending_side: def_side,
                            offender_roster_idx: dr,
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(contact_point[1]),
                            restart_shot_clock_ds: restart_sc,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn resolve_pass_arrival(&mut self, ctx: PassArrivalContext) -> Result<bool, RngBudgetExceeded> {
        let PassArrivalContext {
            pass,
            recv_team,
            off_idx,
            def_idx,
            off_side,
            off_attack_dir,
            recv_r,
            pass_r,
            prev_pos,
            new_pos,
            counting_backcourt,
        } = ctx;
        let receiver_xy = if recv_r == ROSTER_IDX_NONE {
            (new_pos[0], new_pos[1])
        } else {
            let receiver = &self.state.players[usize::from(recv_r)];
            (receiver.x_m, receiver.y_m)
        };
        let cannot_reach = recv_r == ROSTER_IDX_NONE || {
            let receiver = &self.state.players[usize::from(recv_r)];
            let snap = &self.teams[recv_team].players[usize::from(recv_r) % 15];
            let reach = snap.physical.reach_radius_m() + 0.30;
            libm::hypot(receiver.x_m - new_pos[0], receiver.y_m - new_pos[1]) > reach
                || new_pos[2] > snap.physical.standing_reach_cm * 0.01 + receiver.z_m + 0.14
        };
        if cannot_reach {
            // 传球落空：球变为无归属的散球，但不得保留传球速度——否则它会在两拍内
            // 飞出边线并被误记为界外失误（实测每场 132 次）。散球速度按地面物理接管，
            // 水平方向保留但大幅降速。
            // 依 NBA Rule 8 §II-3 / FIBA Art. 23.2.1，球最后触球人仍是传球者，
            // 故此球若出界，责任归传球方。
            self.intent.pre_catch_scan[off_idx] = None;
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball.owner_slot = None;
            self.state.ball.last_touched_by_slot = Some(pass.passer_slot.raw());
            self.state.ball.last_passer_roster_idx = None;
            self.state.ball.velocity_m_s = loose_pass_velocity(self.state.ball.velocity_m_s);
            self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                prior_offense: off_side,
                passer_roster_idx: pass_r,
            });
            self.intent.loose_pass_target = Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
            self.state.game_phase = GamePhase::ReboundScramble;
            self.state.scramble_ticks = 0;
            self.interrupt_harnesses_on_world_event(
                crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                    | crate::engine::l3_cognition::harness::abort_flags::PASS_IN_FLIGHT,
            );
            return Ok(true);
        }
        let planted_receive = {
            let r_rank = usize::from(recv_r) % 15;
            let hands = self.teams[recv_team].players[r_rank].attributes[AttrIdx::HandsCatch];
            let r_cid = canonical_actor_id(self.canonical_team_ids[recv_team], r_rank);
            let u_bob = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                r_cid,
                RngPurpose::StealRoll,
            )?;
            let pass_speed = libm::sqrt(
                self.state
                    .ball
                    .velocity_m_s
                    .iter()
                    .map(|v| v * v)
                    .sum::<f64>(),
            );
            let nearest_defender_distance = self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .filter(|&&roster| roster != ROSTER_IDX_NONE)
                .map(|&roster| {
                    let defender = &self.state.players[usize::from(roster)];
                    libm::hypot(defender.x_m - receiver_xy.0, defender.y_m - receiver_xy.1)
                })
                .fold(f64::INFINITY, f64::min);
            let base_loss_prob = crate::physics::pass::catch_loss_probability(
                hands,
                pass_speed,
                nearest_defender_distance,
                pass.will_bobble,
            );
            let pass_dist_m = libm::hypot(
                pass.target_pos_m[0] - pass.start_pos_m[0],
                pass.target_pos_m[1] - pass.start_pos_m[1],
            );
            let passer_team = usize::from(pass.passer_slot.raw()) / 5;
            let passer_rank = usize::from(pass_r) % 15;
            let passer_acc = if pass_r != ROSTER_IDX_NONE {
                self.teams[passer_team].players[passer_rank].attributes[AttrIdx::PassAccuracy]
            } else {
                75
            };
            let recv_p = &self.state.players[usize::from(recv_r)];
            let recv_speed = libm::hypot(recv_p.vx_m_s, recv_p.vy_m_s);
            let is_lob = pass.pass_kind == crate::physics::pass::LOB;
            let long_pass_disp = crate::physics::pass::long_pass_catch_loss_extra(
                pass_dist_m,
                passer_acc,
                hands,
                recv_speed,
                is_lob,
            );
            let screen_brace_loss = crate::physics::pass::screen_bracing_catch_loss(
                recv_p.action_state == PlayerActionState::SetScreen,
            );
            let loss_prob = (base_loss_prob + long_pass_disp + screen_brace_loss).clamp(0.0, 0.85);
            if u_bob < loss_prob {
                self.intent.pre_catch_scan[off_idx] = None;
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.state.ball.last_touched_by_slot = Some(pass.passer_slot.raw());
                self.state.ball.last_passer_roster_idx = None;
                self.state.ball.velocity_m_s = loose_pass_velocity([
                    (new_pos[0] - prev_pos[0]) * 10.0,
                    (new_pos[1] - prev_pos[1]) * 10.0,
                    1.5,
                ]);
                self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                    prior_offense: off_side,
                    passer_roster_idx: pass_r,
                });
                self.intent.loose_pass_target = Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.scramble_ticks = 0;
                self.interrupt_harnesses_on_world_event(
                    crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                        | crate::engine::l3_cognition::harness::abort_flags::PASS_IN_FLIGHT,
                );
                return Ok(true);
            }
            let rim = self.geom.rim_xy(off_attack_dir);
            let toward = (rim.0 - receiver_xy.0, rim.1 - receiver_xy.1);
            let player = &self.state.players[usize::from(recv_r)];
            !pass.will_bobble
                && self.state.ball_in_frontcourt
                && hands >= 75
                && nearest_defender_distance >= 2.8
                && (1.0..=1.65).contains(&(new_pos[2] - player.z_m))
                && player.z_m <= 0.02
                && player.vz_m_s <= 0.0
                && player.contact_recovery_ticks == 0
                && libm::hypot(player.vx_m_s, player.vy_m_s) <= 0.45
                && libm::cos(player.facing_rad) * toward.0 + libm::sin(player.facing_rad) * toward.1
                    >= 0.85 * libm::hypot(toward.0, toward.1)
        };

        if pass.will_bobble {
            self.intent.pre_catch_scan[off_idx] = None;
        }
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(pass.target_slot.raw());
        self.state.ball.last_touched_by_slot = Some(pass.target_slot.raw());
        self.state.ball.last_passer_roster_idx = Some(pass_r);
        self.state.ball.last_pass_completed_tick = self.state.sim_tick;
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::abort_flags::BALL_OWNER_CHANGED
                | crate::engine::l3_cognition::abort_flags::PASS_IN_FLIGHT,
        );
        if recv_r != ROSTER_IDX_NONE {
            let (rx, ry, rz, r_oob) = {
                let rp = &mut self.state.players[recv_r as usize];
                rp.dribbles_since_catch = 0;
                rp.dribble_cycle_ds = 0;
                rp.dribble_hand = 0;
                rp.dribble_switch_ticks = 0;
                rp.caught_ball_inside_ldb = self.geom.is_in_ldb(rp.x_m, rp.y_m, off_attack_dir);
                rp.action_state = PlayerActionState::Catch;
                // A clean set catch can carry its stance into the regular
                // first read. Its long Catch pose is the canonical marker.
                rp.action_timer_ds = if planted_receive { 8 } else { 2 };
                rp.feet_set_ticks = 0;
                rp.footwork = footwork_for_catch(
                    rp.z_m > 0.02 || rp.vz_m_s > 0.0,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
                (rp.x_m, rp.y_m, rp.z_m, rp.oob_reentry_pending)
            };
            if rz <= 0.02 && (self.geom.is_out_of_bounds(rx, ry) || r_oob) {
                self.push_event(GameRecordEventPayload::PassCompleted {
                    passer_roster_idx: pass_r,
                    catcher_roster_idx: recv_r,
                    bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
                });
                self.trigger_oob_violation(
                    rx,
                    ry,
                    Some(pass.target_slot.raw()),
                    off_side,
                    false,
                    false,
                );
                return Ok(true);
            }
            let catch_ball_x = new_pos[0];
            let control_frontcourt =
                self.player_control_is_in_frontcourt(recv_team, recv_r, catch_ball_x);
            if self.state.ball_in_frontcourt
                && rz <= 0.02
                && self.player_control_touches_backcourt(recv_team, recv_r, catch_ball_x)
            {
                self.push_event(GameRecordEventPayload::PassCompleted {
                    passer_roster_idx: pass_r,
                    catcher_roster_idx: recv_r,
                    bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
                });
                self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, recv_r);
                return Ok(true);
            }
            if control_frontcourt {
                let crossed_frontcourt = !self.state.ball_in_frontcourt;
                self.state.ball_in_frontcourt = true;
                self.state.backcourt_8s_timer_ds = 0;
                if crossed_frontcourt {
                    self.interrupt_harnesses_on_world_event(
                        crate::engine::l3_cognition::harness::abort_flags::ALL_LIVE_EVENTS,
                    );
                }
            } else if counting_backcourt && self.advance_backcourt_count(off_side, pass_r) {
                return Ok(true);
            }
        }
        self.push_event(GameRecordEventPayload::PassCompleted {
            passer_roster_idx: pass_r,
            catcher_roster_idx: recv_r,
            bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
        });
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED,
        );
        // Domino rotation: when the ball changes hands, the defense
        // shifts one link along the configured rotation chain so the
        // new ball handler is picked up by the next defender.
        if recv_r != ROSTER_IDX_NONE && self.state.ball_in_frontcourt {
            let _new_handler_pos = pass.target_slot.lineup_pos();
            // Emergence v2: defenders react autonomously via WorldBelief & ActiveIntent (no central domino write)
        }
        Ok(false)
    }
}

#[cfg(test)]
mod m56_ssot_tests {
    use super::*;
    use crate::engine::l1_physics::screens::{
        is_screen_legally_planted_speed, SCREEN_PLANTED_MAX_SPEED_M_S,
    };
    use crate::engine::l3_cognition::harness::{BeliefSlot, WorldBelief};
    use crate::physics::CourtGeometry;
    use crate::EngineTunables;

    #[test]
    fn m56_court_geometry_nba_vs_fiba_inbound_and_screen_speed_ssot() {
        let nba = CourtGeometry::from_rules(&hoops_spec::RuleSet::nba_default().court);
        let fiba = CourtGeometry::from_rules(&hoops_spec::RuleSet::fiba_default().court);
        let nba_expected = nba.half_length_m - 8.5344;
        let fiba_expected = fiba.half_length_m - 8.325;
        assert!(
            (nba.frontcourt_sideline_inbound_x(1.0) - nba_expected).abs() < 1e-6,
            "NBA frontcourt sideline inbound must be half_length - 8.5344m"
        );
        assert!(
            (fiba.frontcourt_sideline_inbound_x(1.0) - fiba_expected).abs() < 1e-6,
            "FIBA frontcourt sideline inbound must be half_length - 8.325m"
        );
        assert!(
            (nba.frontcourt_sideline_inbound_x(-1.0) + nba_expected).abs() < 1e-6
                && (fiba.frontcourt_sideline_inbound_x(-1.0) + fiba_expected).abs() < 1e-6,
            "Frontcourt sideline inbound x must be 180-degree symmetric"
        );
        assert!(is_screen_legally_planted_speed(0.25, 0.25));
        assert!(!is_screen_legally_planted_speed(
            SCREEN_PLANTED_MAX_SPEED_M_S + 0.05,
            0.0
        ));
    }

    #[test]
    fn m56_eval_pass_interception_3d_lob_clears_mid_lane_defender() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            42,
            hoops_spec::RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let sim = SimulationEngine::new(&spec, &mut crate::NullSimSink).expect("init engine");
        let tunables = EngineTunables::default();
        let mut belief = WorldBelief::default();
        let def_slot = 5;
        belief.actors[def_slot] = BeliefSlot {
            pos_xy: [4.0, 0.0],
            vel_xy: [0.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: core::f64::consts::PI,
            staleness_ticks: 0,
            visible: true,
            active: true,
            has_ball: false,
            dribble_gathered: false,
            action_cue: 0,
            signal_cue: 0,
            signal_target_slot: 0xFF,
        };
        let def_lineup = [
            sim.state.team_states[1].active_lineup_slots[0],
            ROSTER_IDX_NONE,
            ROSTER_IDX_NONE,
            ROSTER_IDX_NONE,
            ROSTER_IDX_NONE,
        ];
        let start_xy = [0.0, 0.0];
        let target_xy = [8.0, 0.0];
        let dur_chest = crate::physics::pass::default_duration_s(
            PassKind::Chest as u8,
            [start_xy[0], start_xy[1], 1.40],
            [target_xy[0], target_xy[1], 1.35],
        );
        let dur_lob = crate::physics::pass::default_duration_s(
            PassKind::Lob as u8,
            [start_xy[0], start_xy[1], 1.40],
            [target_xy[0], target_xy[1], 1.35],
        );
        let p_chest = eval_pass_interception_prob(
            PassKind::Chest,
            &sim.teams[0].players[0],
            &def_lineup,
            &sim.teams[1].players,
            &belief,
            1,
            start_xy,
            target_xy,
            8.0,
            dur_chest,
            &tunables,
        );
        let p_lob = eval_pass_interception_prob(
            PassKind::Lob,
            &sim.teams[0].players[0],
            &def_lineup,
            &sim.teams[1].players,
            &belief,
            1,
            start_xy,
            target_xy,
            8.0,
            dur_lob,
            &tunables,
        );
        let expected_lob_only =
            (8.0_f64 * 0.008 + ((dur_lob - 0.65).max(0.0) * 0.16).min(0.16)) as f32;
        assert!(
            (p_lob - expected_lob_only).abs() < 1e-4,
            "3D lob must completely clear mid-lane defender (only base+hang risk): lob={p_lob:.4}, expected={expected_lob_only:.4}"
        );
        // Chest pass through defender has zero lob_hang_risk yet must still exceed pure distance risk significantly
        let chest_base_only = (8.0_f64 * 0.008) as f32;
        assert!(
            p_chest > chest_base_only + 0.04,
            "3D chest pass directly through mid-lane defender must carry clear interception risk: chest={p_chest:.4}, base={chest_base_only:.4}"
        );
    }

    #[test]
    fn m56_on_ball_action_legality_matches_motor_gates() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            42,
            hoops_spec::RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sim = SimulationEngine::new(&spec, &mut crate::NullSimSink).expect("init engine");
        let owner_r = sim.state.team_states[0].active_lineup_slots[0];

        // 1. Clean idle state
        sim.state.players[owner_r as usize].action_state = PlayerActionState::Idle;
        sim.state.players[owner_r as usize].action_timer_ds = 0;
        sim.state.players[owner_r as usize].contact_recovery_ticks = 0;
        sim.state.ball.live_ball_03s_restricted = false;
        let leg = sim.on_ball_action_legality(owner_r);
        assert!(!leg.in_action_recovery);
        assert!(!leg.unplanted_catch_hold);
        assert!(!leg.planted_catch_only_shoot_or_pass);
        assert!(!leg.restricted_03s);

        // 2. Unplanted catch hold: Catch with action_timer_ds > 0 but no planted gather_tick
        sim.state.sim_tick = 100;
        sim.state.ball.last_pass_completed_tick = 100;
        sim.state.ball.last_passer_roster_idx =
            Some(sim.state.team_states[0].active_lineup_slots[1]);
        sim.state.players[owner_r as usize].action_state = PlayerActionState::Catch;
        sim.state.players[owner_r as usize].action_timer_ds = 8;
        sim.state.players[owner_r as usize].footwork.gather_tick = None;
        let leg_unplanted = sim.on_ball_action_legality(owner_r);
        assert!(leg_unplanted.unplanted_catch_hold);
        assert!(!leg_unplanted.planted_catch_only_shoot_or_pass);

        // 3. Planted catch hold: gather_tick matches pass completed tick & timer+age >= 8
        sim.state.players[owner_r as usize].footwork.gather_tick = Some(100);
        let leg_planted = sim.on_ball_action_legality(owner_r);
        assert!(!leg_planted.unplanted_catch_hold);
        assert!(leg_planted.planted_catch_only_shoot_or_pass);

        // 4. Action recovery & 0.3s restriction
        sim.state.players[owner_r as usize].action_state = PlayerActionState::Pass;
        sim.state.players[owner_r as usize].action_timer_ds = 2;
        sim.state.ball.live_ball_03s_restricted = true;
        let leg_rec = sim.on_ball_action_legality(owner_r);
        assert!(leg_rec.in_action_recovery);
        assert!(leg_rec.restricted_03s);
    }
}
