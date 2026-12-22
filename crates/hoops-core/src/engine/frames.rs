use crate::wire_schema_v1::*;

use super::SimulationEngine;

/// 从脚步记录构造 16 B 公开遥测：`pivot_foot == 0` 时中枢脚坐标必须为哨兵值，标志位定义见 §10.3
pub(super) fn footwork_telemetry(
    fw: &FootworkRecord,
    closely_guarded_timer_ds: u8,
) -> FootworkTelemetryPublic {
    let has_pivot = fw.pivot_foot != PivotFoot::Unset;
    let (pivot_x_mm, pivot_y_mm) = match (has_pivot, fw.pivot_pos_mm) {
        (true, Some((x, y))) => (x, y),
        _ => (i16::MIN, i16::MIN),
    };
    let mut flags = 0u8;
    if fw.landed_simultaneously_after_step1 {
        flags |= 0x01;
    }
    if fw.pivot_lifted_for_shot_or_pass {
        flags |= 0x02;
    }
    if fw.gather_on_air_catch {
        flags |= 0x04;
    }
    if fw.foot_touched_down_while_lifted {
        flags |= 0x08;
    }
    if fw.jump_tick.is_some() {
        flags |= 0x10;
    }
    if fw.release_tick.is_some() {
        flags |= 0x20;
    }
    FootworkTelemetryPublic {
        dribble_status: fw.dribble_status as u8,
        pivot_foot: fw.pivot_foot as u8,
        steps_since_gather: fw.steps_since_gather,
        footwork_flags: flags,
        pivot_x_mm,
        pivot_y_mm,
        gather_game_clock_ds: fw.gather_game_clock_ds.unwrap_or(0xFFFF),
        closely_guarded_timer_ds: u16::from(closely_guarded_timer_ds),
        gather_tick: fw.gather_tick.unwrap_or(0xFFFF_FFFF),
    }
}

/// 接球时新建脚步记录：腾空接球时中枢脚留待着地确立，地面接球则由第一步确立
pub(super) fn footwork_for_catch(
    airborne: bool,
    sim_tick: u32,
    game_clock_ds: u16,
) -> FootworkRecord {
    FootworkRecord {
        dribble_status: if airborne {
            DribbleStatus::AirborneWithBall
        } else {
            DribbleStatus::LiveTripleThreat
        },
        gather_tick: Some(sim_tick),
        gather_game_clock_ds: Some(game_clock_ds),
        gather_on_air_catch: airborne,
        ..FootworkRecord::default()
    }
}

/// Transition an active dribbler into a held-ball gather at the exact decision tick.
pub(super) fn register_gather(
    fw: &mut FootworkRecord,
    x_m: f64,
    y_m: f64,
    sim_tick: u32,
    game_clock_ds: u16,
) -> bool {
    if fw.dribble_status != DribbleStatus::Dribbling {
        return false;
    }
    fw.dribble_status = DribbleStatus::Gathered;
    fw.gather_tick = Some(sim_tick);
    fw.gather_game_clock_ds = Some(game_clock_ds);
    fw.gather_on_air_catch = false;
    fw.pivot_foot = PivotFoot::Unset;
    fw.steps_since_gather = 0;
    fw.landed_simultaneously_after_step1 = false;
    fw.jump_tick = None;
    fw.release_tick = None;
    fw.pivot_lifted_for_shot_or_pass = false;
    fw.foot_touched_down_while_lifted = false;
    fw.pivot_pos_mm = match (
        crate::wire_schema_v1::frames::quantize_mm(x_m),
        crate::wire_schema_v1::frames::quantize_mm(y_m),
    ) {
        (Ok((x, _)), Ok((y, _))) => Some((x, y)),
        _ => None,
    };
    true
}

impl SimulationEngine {
    /// 按球员大名单索引构造脚步遥测，供规则事件携带
    pub(super) fn footwork_telemetry_for(&self, roster_idx: u8) -> FootworkTelemetryPublic {
        if (roster_idx as usize) < self.state.players.len() {
            footwork_telemetry(
                &self.state.players[usize::from(roster_idx)].footwork,
                self.state.closely_guarded_timer_ds,
            )
        } else {
            FootworkTelemetryPublic::default()
        }
    }
}

// 帧投影：把 GameState 与瞬态规划缓冲投影为 V1 Public / Debug 帧，不读取任何战术私有计划
impl SimulationEngine {
    pub fn build_frames(&self, tick: u32) -> (PublicFrameV1, DebugOverlayFrameV1) {
        let mut pub_players = [PlayerFrameSlotV1::inactive(); 10];
        let mut dbg_players = [PlayerDebugSlotV1::inactive(); 10];
        let offense = self
            .state
            .possession_side
            .and_then(|side| side.team_index());
        for team_idx in 0..2 {
            let line = &self.state.team_states[team_idx].active_lineup_slots;
            for (p_pos, &r_idx) in line.iter().enumerate() {
                let slot_idx = team_idx * 5 + p_pos;
                if r_idx == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &self.state.players[r_idx as usize];
                let (x_mm, _) =
                    crate::wire_schema_v1::frames::quantize_mm(p.x_m).unwrap_or((0, true));
                let (y_mm, _) =
                    crate::wire_schema_v1::frames::quantize_mm(p.y_m).unwrap_or((0, true));
                let vx_dm_s =
                    crate::wire_schema_v1::frames::quantize_vel_dm_s(p.vx_m_s).unwrap_or(0);
                let vy_dm_s =
                    crate::wire_schema_v1::frames::quantize_vel_dm_s(p.vy_m_s).unwrap_or(0);
                let facing_bin =
                    crate::wire_schema_v1::frames::quantize_facing_bin(p.facing_rad).unwrap_or(0);
                let mut p_flags = 0u8;
                if self.state.ball.owner_slot == Some(slot_idx as u8) {
                    p_flags |= 0x01;
                }
                // SetScreen is also an internal attempt used for moving-screen
                // foul evaluation. A moving or airborne attempt is not a planted
                // screen cue on the public court.
                let screen_attempt = p.action_state == PlayerActionState::SetScreen;
                let moving_screen = screen_attempt
                    && !crate::engine::l1_physics::screens::is_screen_legally_planted_speed(
                        p.vx_m_s, p.vy_m_s,
                    );
                let planted_screen = screen_attempt
                    && self.state.game_phase == GamePhase::LiveBall
                    && p.z_m <= 0.02
                    && p.vz_m_s <= 0.0
                    && !moving_screen;
                if planted_screen {
                    p_flags |= 0x02;
                }
                if p.z_m > 0.02 {
                    p_flags |= 0x04;
                }
                if p.paint_timer_ds >= 25 {
                    p_flags |= 0x08;
                }
                if p.personal_fouls >= 4 {
                    p_flags |= 0x10;
                }
                if p.footwork.dribble_status == DribbleStatus::Gathered {
                    p_flags |= 0x20;
                }
                if self.state.slot_contact_timer_ds[slot_idx] > 0 {
                    p_flags |= 0x40;
                }
                pub_players[slot_idx] = PlayerFrameSlotV1 {
                    roster_idx: r_idx,
                    x_mm,
                    y_mm,
                    vx_dm_s,
                    vy_dm_s,
                    facing_bin,
                    visible_action: match p.action_state {
                        PlayerActionState::PumpFake => PlayerActionState::ShootJumper as u8,
                        PlayerActionState::SetScreen if !planted_screen => {
                            if moving_screen {
                                PlayerActionState::Jog as u8
                            } else {
                                PlayerActionState::Idle as u8
                            }
                        }
                        action => action as u8,
                    },
                    public_flags: p_flags,
                };
                let (ttx, tty) = self.transient_target_xy[slot_idx];
                let (target_x_m, target_y_m) = if ttx.is_finite() && tty.is_finite() {
                    (ttx, tty)
                } else {
                    (p.x_m, p.y_m)
                };
                let other = 1 - team_idx;
                let matchup_pos = match offense {
                    Some(o) if o == team_idx => self.state.defense_plans[other]
                        .matchups()
                        .iter()
                        .position(|&pos| usize::from(pos) == p_pos),
                    Some(_) => Some(usize::from(
                        self.state.defense_plans[team_idx].matchups()[p_pos],
                    )),
                    None => None,
                };
                let opp_slot = matchup_pos
                    .filter(|&pos| {
                        self.state.team_states[other]
                            .active_lineup_slots
                            .get(pos)
                            .is_some_and(|&roster| roster != ROSTER_IDX_NONE)
                    })
                    .map_or(0xFF, |pos| (other * 5 + pos) as u8);
                dbg_players[slot_idx] = PlayerDebugSlotV1 {
                    target_x_cm: crate::wire_schema_v1::frames::quantize_cm(target_x_m)
                        .unwrap_or(0),
                    target_y_cm: crate::wire_schema_v1::frames::quantize_cm(target_y_m)
                        .unwrap_or(0),
                    defender_slot: opp_slot,
                    burst_energy: p.burst_energy.round().clamp(0.0, 100.0) as u8,
                    cum_stamina: p.cumulative_stamina.round().clamp(0.0, 100.0) as u8,
                    rhythm_quant: (p.rhythm_score * 100.0).round().clamp(-100.0, 100.0) as i8,
                    epv_centi: self.transient_epv_centi[slot_idx],
                    debug_flags: self.transient_debug_flags[slot_idx],
                };
            }
        }

        let (bx, _) = crate::wire_schema_v1::frames::quantize_mm(self.state.ball.position_m[0])
            .unwrap_or((0, true));
        let (by, _) = crate::wire_schema_v1::frames::quantize_mm(self.state.ball.position_m[1])
            .unwrap_or((0, true));
        let bz = crate::wire_schema_v1::frames::quantize_z_mm(self.state.ball.position_m[2])
            .unwrap_or(0);

        let mut b_flags = 0u8;
        if self.state.ball.rim_touched_this_shot || (self.state.ball_fx_flags & 0x01) != 0 {
            b_flags |= 1 << 0;
        }
        if self.state.ball.backboard_contact_this_shot != BackboardContact::None
            || (self.state.ball_fx_flags & 0x02) != 0
        {
            b_flags |= 1 << 1;
        }
        if (self.state.ball_fx_flags & 0x04) != 0 {
            b_flags |= 1 << 2;
        }
        if (self.state.ball_fx_flags & 0x08) != 0 {
            b_flags |= 1 << 3;
        }
        if (self.state.ball_fx_flags & 0x10) != 0 {
            b_flags |= 1 << 4;
        }
        if self.state.game_clock_ticked_this_step {
            b_flags |= 1 << 5;
        }
        if self.state.shot_clock_running {
            b_flags |= 1 << 6;
        }

        let (display_side, display_clock) =
            match (self.state.game_phase, self.state.inbound_context.as_ref()) {
                (GamePhase::InboundSetup, Some(inb)) => (
                    Some(inb.side),
                    inb.pending_shot_clock_ds
                        .filter(|&sc| self.state.game_clock_ds > sc),
                ),
                _ => (self.state.possession_side, self.state.shot_clock_ds),
            };

        let pub_frame = PublicFrameV1 {
            tick,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: encode_shot_clock_opt(display_clock),
            game_phase: self.state.game_phase as u8,
            possession_side: display_side.map_or(2, |s| s as u8),
            score_home: self.state.team_states[0].score_on_court,
            score_away: self.state.team_states[1].score_on_court,
            ball_x_mm: bx,
            ball_y_mm: by,
            ball_z_mm: bz,
            ball_state: self.state.ball.ball_state as u8,
            ball_owner_slot: self.state.ball.owner_slot.map_or(-1, |s| s as i8),
            ball_flags: b_flags,
            players: pub_players,
        };

        let off_idx = offense.unwrap_or(0);
        let active_play_idx = self
            .playbooks
            .iter()
            .position(|p| p.play_id == self.state.active_play_id[off_idx])
            .map_or(0xFFFF, |i| i as u16);
        let active_def_rule_idx = self.transient_def_rule_idx;

        let dbg_frame = DebugOverlayFrameV1 {
            tick,
            active_play_idx,
            active_def_rule_idx,
            player_debug: dbg_players,
        };
        (pub_frame, dbg_frame)
    }
}

#[cfg(test)]
mod footwork_telemetry_tests {
    use super::*;

    #[test]
    fn register_gather_latches_the_exact_pickup_tick_and_resets_pivot_phase() {
        let mut fw = FootworkRecord {
            dribble_status: DribbleStatus::Dribbling,
            pivot_foot: PivotFoot::Right,
            steps_since_gather: 2,
            gather_on_air_catch: true,
            landed_simultaneously_after_step1: true,
            jump_tick: Some(8),
            release_tick: Some(9),
            pivot_lifted_for_shot_or_pass: true,
            foot_touched_down_while_lifted: true,
            ..FootworkRecord::default()
        };
        assert!(register_gather(&mut fw, 3.25, -1.5, 22, 451));
        assert_eq!(fw.dribble_status, DribbleStatus::Gathered);
        assert_eq!(fw.gather_tick, Some(22));
        assert_eq!(fw.gather_game_clock_ds, Some(451));
        assert!(!fw.gather_on_air_catch);
        assert_eq!(fw.pivot_foot, PivotFoot::Unset);
        assert_eq!(fw.pivot_pos_mm, Some((3250, -1500)));
        assert_eq!(fw.steps_since_gather, 0);
        assert!(!fw.landed_simultaneously_after_step1);
        assert_eq!(fw.jump_tick, None);
        assert_eq!(fw.release_tick, None);
        assert!(!fw.pivot_lifted_for_shot_or_pass);
        assert!(!fw.foot_touched_down_while_lifted);

        let latched = fw;
        assert!(!register_gather(&mut fw, 0.0, 0.0, 23, 450));
        assert_eq!(
            fw, latched,
            "gather is a one-way transition from live dribbling"
        );
    }

    #[test]
    fn footwork_telemetry_encodes_gather_pivot_and_release_flags() {
        let ground_catch = footwork_for_catch(false, 12, 345);
        assert_eq!(ground_catch.dribble_status, DribbleStatus::LiveTripleThreat);
        assert_eq!(ground_catch.gather_tick, Some(12));
        assert_eq!(ground_catch.gather_game_clock_ds, Some(345));
        assert_eq!(ground_catch.pivot_foot, PivotFoot::Unset);
        assert_eq!(
            ground_catch.steps_since_gather, 0,
            "a grounded catch is the zero step"
        );
        assert!(!ground_catch.gather_on_air_catch);
        assert!(!crate::tactics::violates_double_dribble(
            &ground_catch,
            PlayerActionState::Drive
        ));
        let zero_step_actions =
            crate::tactics::legal_actions_for_holder(&ground_catch, &[(1, 1)], true);
        assert!(zero_step_actions.contains(&crate::tactics::CandidateAction::Drive { corridor: 0 }));

        let mut airborne_catch = footwork_for_catch(true, 13, 344);
        assert_eq!(
            airborne_catch.dribble_status,
            DribbleStatus::AirborneWithBall
        );
        airborne_catch.pivot_foot = PivotFoot::Left;
        airborne_catch.pivot_pos_mm = Some((1200, -900));
        airborne_catch.steps_since_gather = 1;
        airborne_catch.landed_simultaneously_after_step1 = true;
        airborne_catch.pivot_lifted_for_shot_or_pass = true;
        airborne_catch.jump_tick = Some(14);
        airborne_catch.release_tick = Some(15);
        let telemetry = footwork_telemetry(&airborne_catch, 7);
        let mut telemetry_bytes = Vec::new();
        telemetry.write_le(&mut telemetry_bytes);
        assert_eq!(
            telemetry_bytes.len(),
            crate::wire_schema_v1::frames::FOOTWORK_TELEMETRY_BYTES
        );
        let mut telemetry_reader =
            crate::canonical_le_bytes::CanonicalReader::new(&telemetry_bytes);
        assert_eq!(
            FootworkTelemetryPublic::read_le(&mut telemetry_reader).unwrap(),
            telemetry
        );
        assert!(telemetry_reader.ensure_eof().is_ok());
        assert_eq!(telemetry.footwork_flags, 0b0011_0111);
        assert_eq!(telemetry.pivot_foot, PivotFoot::Left as u8);
        assert_eq!((telemetry.pivot_x_mm, telemetry.pivot_y_mm), (1200, -900));
        assert_eq!(
            (telemetry.gather_game_clock_ds, telemetry.gather_tick),
            (344, 13)
        );
        assert_eq!(telemetry.closely_guarded_timer_ds, 7);

        let unset = footwork_telemetry(&ground_catch, 0);
        assert_eq!((unset.pivot_x_mm, unset.pivot_y_mm), (i16::MIN, i16::MIN));
    }

    #[test]
    fn inbound_setup_frame_projects_inbound_side_and_valid_pending_shot_clock() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            42,
            hoops_spec::RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut eng = SimulationEngine::new(&spec, &mut crate::NullSimSink).expect("init engine");
        eng.state.game_phase = GamePhase::InboundSetup;
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.shot_clock_ds = Some(140);
        eng.state.game_clock_ds = 600;
        eng.state.inbound_context = Some(crate::state::InboundContext {
            side: CommandSide::Away,
            spot: hoops_spec::enums::InboundSpot::BackcourtEndline,
            sideline_side: hoops_spec::enums::CourtSideLine::TableSide,
            allow_endline_run: true,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: true,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: hoops_spec::enums::InboundSpot::BackcourtEndline,
            pending_shot_clock_ds: Some(240),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: true,
            post_made_last_ft: false,
        });

        let (pf, _) = eng.build_frames(10);
        // Display frame projects inbound side & pending 24.0s clock without mutating internal state.
        assert_eq!(pf.possession_side, CommandSide::Away as u8);
        assert_eq!(pf.shot_clock_ds, 240);
        assert_eq!(eng.state.possession_side, Some(CommandSide::Home));

        // When game clock <= pending shot clock, shot clock must be turned off (0xFFFF).
        eng.state.game_clock_ds = 200;
        let (pf_off, _) = eng.build_frames(11);
        assert_eq!(pf_off.possession_side, CommandSide::Away as u8);
        assert_eq!(pf_off.shot_clock_ds, 0xFFFF);
    }
}
