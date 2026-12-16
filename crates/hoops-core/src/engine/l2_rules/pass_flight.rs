//! L2 传球飞行、传球路线抢断/拨球干扰与接球/散球结算。

use crate::config_ir::{AttrIdx, PlayActionKindV2};
#[cfg(test)]
use crate::engine::probes::clutch_probe;
use crate::engine::{frames::footwork_for_catch, SimulationEngine};
use crate::execution_hooks;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::canonical_actor_id;
use crate::rules::{compute_shot_clock_reset, set_clocks_exact_ds, ShotClockScenario};
use crate::{enums::*, events::*, state::*};

/// 传球落空后的散球速度（m/s）：水平方向保留传球方向但大幅降速，竖直方向下落到地面
/// 由地面物理（恢复系数 / 切向保留 / 滚动减速）接管。
const LOOSE_PASS_SPEED_M_S: f64 = 4.8;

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
        self.tick_transition_window(off_idx);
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
                    let scale = 1.0 / (pass.total_flight_ticks.max(1) as f64);
                    let (clean_mult, clean_cap, defl_mult, defl_cap) = (14.0, 0.42, 16.0, 0.44);
                    let pt_clean = if can_reach {
                        (p_clean * scale * clean_mult).min(clean_cap)
                    } else {
                        0.0
                    };
                    let pt_defl = if can_reach {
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
                        self.reset_possession_epoch();
                        self.record_defense_possession_outcome(def_idx, pass_team, 0);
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
            #[cfg(test)]
            clutch_probe::loose_pass("unreachable_endpoint");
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
            let loss_prob = if self.shot_kinematics.is_some() && nearest_defender_distance < 1.8 {
                (base_loss_prob * 1.85).clamp(0.0, 0.28)
            } else {
                base_loss_prob
            };
            if u_bob < loss_prob {
                #[cfg(test)]
                clutch_probe::loose_pass("failed_catch_roll");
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
        self.wake_offball_actors_on_event(0, true);
        self.wake_offball_actors_on_event(1, true);
        self.wake_defense_actors_on_event(0, true);
        self.wake_defense_actors_on_event(1, true);
        if recv_r != ROSTER_IDX_NONE {
            let (rx, ry, rz, r_oob) = {
                let rp = &mut self.state.players[recv_r as usize];
                rp.dribbles_since_catch = 0;
                rp.caught_ball_inside_ldb = self.geom.is_in_ldb(rp.x_m, rp.y_m, off_attack_dir);
                rp.action_state = PlayerActionState::Catch;
                // A clean set catch can carry its stance into the regular
                // first read. Its long Catch pose is the canonical marker.
                rp.action_timer_ds = if planted_receive { 8 } else { 5 };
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
                self.state.ball_in_frontcourt = true;
                self.state.backcourt_8s_timer_ds = 0;
            } else if counting_backcourt && self.advance_backcourt_count(off_side, pass_r) {
                return Ok(true);
            }
        }
        self.push_event(GameRecordEventPayload::PassCompleted {
            passer_roster_idx: pass_r,
            catcher_roster_idx: recv_r,
            bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
        });
        // Domino rotation: when the ball changes hands, the defense
        // shifts one link along the configured rotation chain so the
        // new ball handler is picked up by the next defender.
        if recv_r != ROSTER_IDX_NONE && self.state.ball_in_frontcourt {
            let new_handler_pos = pass.target_slot.lineup_pos();
            let _moved = self.apply_domino_rotation(def_idx, new_handler_pos);
        }
        // Trigger Flow Pass & Cut on perimeter frontcourt pass
        if self.state.ball_in_frontcourt
            && pass_r != ROSTER_IDX_NONE
            && ((pass_r as usize) / 15) == off_idx
        {
            let pr_rank = (pass_r as usize).saturating_sub(off_idx * 15);
            let obm = self.teams[off_idx]
                .players
                .get(pr_rank)
                .map_or(0, |pl| pl.attributes[AttrIdx::OffBallMovement]);
            let pass_pos = pass.passer_slot.lineup_pos();
            let is_setting_screen = self
                .active_play_graph_action(off_idx, pass_pos)
                .map(|action| {
                    matches!(
                        action.action_kind,
                        PlayActionKindV2::SetScreen
                            | PlayActionKindV2::GhostScreen
                            | PlayActionKindV2::GortatSeal
                    )
                })
                .unwrap_or_else(|| {
                    let pass_role =
                        self.state.slot_bindings[off_idx].role_for_slot_or_default(pass_pos);
                    self.active_play_phase(off_idx).is_some_and(|phase| {
                        phase.actions[pass_role].0 == PlayActionKindV2::SetScreen as u8
                    })
                });
            if !is_setting_screen && !self.uses_strict_offball(off_idx, pass_r) {
                let rim_pt = self.geom.rim_xy(off_attack_dir);
                let mut active_cutters = 0usize;
                let mut paint_clear = true;
                for op_pos in 0..5 {
                    let or_s = self.state.team_states[off_idx].active_lineup_slots[op_pos];
                    if or_s != ROSTER_IDX_NONE {
                        let tp = &self.state.players[or_s as usize];
                        if tp.offball_cut_timer_ds > 0
                            && matches!(tp.offball_cut_kind, 1 | 2 | 4 | 5)
                        {
                            active_cutters += 1;
                        }
                        if or_s != pass_r && libm::hypot(tp.x_m - rim_pt.0, tp.y_m - rim_pt.1) < 2.6
                        {
                            paint_clear = false;
                        }
                    }
                }
                let pp = &self.state.players[pass_r as usize];
                let d_rim = libm::hypot(pp.x_m - rim_pt.0, pp.y_m - rim_pt.1);
                if active_cutters == 0 && paint_clear && d_rim > 4.8 && pp.offball_cut_timer_ds == 0
                {
                    use execution_hooks::PassCutChoice::{Cut, Stay};
                    let observation = self.player_policy_observation(off_idx, pass_r);
                    let proposed = execution_hooks::decide_without_rng(
                        self.policies.at_player::<execution_hooks::PassAndCut>(
                            observation,
                            self.player_policy_slot(observation.roster),
                        ),
                        &observation,
                        &[Stay, Cut],
                        &obm,
                        |&attribute| Some(if attribute >= 68 { Cut } else { Stay }),
                        |_| true,
                    );
                    if self.accept_policy::<execution_hooks::PassAndCut>(off_idx, proposed)
                        == Some(Cut)
                    {
                        let pp = &mut self.state.players[usize::from(pass_r)];
                        pp.offball_cut_kind = 1;
                        pp.offball_cut_timer_ds = 16;
                        pp.offball_cut_side = if pp.y_m >= 0.0 { 1 } else { -1 };
                    }
                }
            }
        }
        Ok(false)
    }
}
