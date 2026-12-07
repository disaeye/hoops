//! Canonical wire codec for `EngineTunables` (`PSM`).
//!
//! The domain type and its ownership grouping live in `crate::tunables`. This
//! module owns the frozen V1/V2 byte layout: field order, scalar count (117/173)
//! and the revision-2 physics arrays. The order interleaves the domain groups,
//! which is exactly why it is kept here instead of on the struct.
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};

pub use crate::tunables::{
    default_ball_ground_params, default_contact_params, default_locomotion_params,
    default_shot_windup_params, CoachPrefs, DecisionPrefs, EngineTunables, PhysicsTunables,
    RefereeTunables, ResolutionTunables, StaminaTunables,
};

impl CanonicalLeBytes for EngineTunables {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.tunables_schema_version.write_canonical_le(out);
        self.physics
            .max_offball_speed_min_max_m_s
            .write_canonical_le(out);
        self.stamina
            .burst_drain_speed_trigger_u
            .write_canonical_le(out);
        self.stamina
            .burst_drain_speed_offset_u
            .write_canonical_le(out);
        self.stamina.burst_drain_speed_coeff.write_canonical_le(out);
        self.stamina
            .burst_drain_contact_coeff
            .write_canonical_le(out);
        self.stamina.burst_recovery_rate.write_canonical_le(out);
        self.stamina.stamina_factor_base.write_canonical_le(out);
        self.stamina.stamina_factor_slope.write_canonical_le(out);
        self.stamina
            .cum_stamina_base_drain_per_live_tick
            .write_canonical_le(out);
        self.stamina
            .cum_stamina_burst_load_coeff
            .write_canonical_le(out);
        self.stamina
            .bench_stamina_recovery_per_live_tick
            .write_canonical_le(out);
        self.stamina
            .timeout_stamina_recovery
            .write_canonical_le(out);
        self.stamina
            .period_break_stamina_recovery
            .write_canonical_le(out);
        self.stamina
            .halftime_stamina_recovery
            .write_canonical_le(out);
        self.stamina
            .fatigue_penalty_threshold
            .write_canonical_le(out);
        self.stamina
            .fatigue_penalty_exponent
            .write_canonical_le(out);
        self.resolution.rhythm_logit_cap.write_canonical_le(out);
        self.resolution
            .timeout_momentum_decay_ratio
            .write_canonical_le(out);
        self.physics
            .help_reaction_delay_min_max_ds
            .write_canonical_le(out);
        self.stamina.injury_base_prob.write_canonical_le(out);
        self.decision.pace_tempo_scale.write_canonical_le(out);
        self.decision.transition_push_scale.write_canonical_le(out);
        self.resolution.shot_zone_bias_3.write_canonical_le(out);
        self.resolution.shot_alpha_zone.write_canonical_le(out);
        self.resolution.shot_alpha_style.write_canonical_le(out);
        self.resolution.shot_alpha_range.write_canonical_le(out);
        self.resolution.shot_alpha_contest.write_canonical_le(out);
        self.resolution
            .shot_contest_attr_relief
            .write_canonical_le(out);
        self.resolution.shot_alpha_fatigue.write_canonical_le(out);
        self.resolution.shot_alpha_rhythm.write_canonical_le(out);
        self.resolution.bank_make_max_prob.write_canonical_le(out);
        self.resolution.swish_base.write_canonical_le(out);
        self.resolution.swish_contest_slope.write_canonical_le(out);
        self.resolution
            .swish_zone_attr_coeff
            .write_canonical_le(out);
        self.resolution.swish_prob_min_max.write_canonical_le(out);
        self.resolution.airball_base.write_canonical_le(out);
        self.resolution
            .airball_contest_coeff
            .write_canonical_le(out);
        self.resolution.airball_range_coeff.write_canonical_le(out);
        self.resolution
            .airball_attr_relief_coeff
            .write_canonical_le(out);
        self.resolution.airball_prob_min_max.write_canonical_le(out);
        self.resolution
            .backboard_only_miss_max_prob
            .write_canonical_le(out);
        self.resolution.bank_miss_max_prob.write_canonical_le(out);
        self.resolution.rebound_sigma_m.write_canonical_le(out);
        self.resolution
            .boxout_disadvantage_factor
            .write_canonical_le(out);
        self.resolution.rebound_attr_weights.write_canonical_le(out);
        self.resolution
            .rebound_fatigue_penalty_coeff
            .write_canonical_le(out);
        self.resolution
            .rebound_tip_continue_prob
            .write_canonical_le(out);
        self.referee
            .shooting_foul_contact_base
            .write_canonical_le(out);
        self.referee.reach_foul_contact_base.write_canonical_le(out);
        self.referee
            .charge_block_contact_scale
            .write_canonical_le(out);
        self.physics.pass_speed_min_max.write_canonical_le(out);
        self.physics.pass_intercept_cone_rad.write_canonical_le(out);
        self.resolution.steal_hazard_base.write_canonical_le(out);
        self.resolution
            .gathered_steal_hazard_mult
            .write_canonical_le(out);
        self.resolution
            .hustle_loose_ball_scale
            .write_canonical_le(out);
        self.decision
            .decision_softmax_temp_base
            .write_canonical_le(out);
        self.physics
            .shot_release_duration_ds
            .write_canonical_le(out);
        self.decision.wp_avg_poss_ds.write_canonical_le(out);
        self.decision.wp_first_poss_ev.write_canonical_le(out);
        self.decision.wp_first_poss_var.write_canonical_le(out);
        self.decision.wp_pair_variance.write_canonical_le(out);
        self.decision.wp_floor_var.write_canonical_le(out);
        self.decision
            .wp_alpha_first_03s_scale
            .write_canonical_le(out);
        self.decision
            .wp_alpha_first_03s_max_abs_diff
            .write_canonical_le(out);
        self.decision
            .wp_alpha_first_ramp_ds_and_floor
            .write_canonical_le(out);
        self.decision
            .wp_kill_var_ramp_ds_and_floor
            .write_canonical_le(out);
        self.decision.wp_prune_delta.write_canonical_le(out);
        self.decision
            .wp_mode_max_game_clock_ds
            .write_canonical_le(out);
        self.decision
            .wp_mode_max_abs_score_diff
            .write_canonical_le(out);
        self.decision
            .wp_argmax_clock_threshold_ds
            .write_canonical_le(out);
        self.decision.hold_min_shot_clock_ds.write_canonical_le(out);
        self.decision.hold_eval_horizon_ds.write_canonical_le(out);
        self.decision
            .hold_reeval_interval_ds
            .write_canonical_le(out);
        self.decision.epv_halfcourt_base.write_canonical_le(out);
        self.decision.epv_hold_clock_params.write_canonical_le(out);
        self.decision.epv_gamma_extra.write_canonical_le(out);
        self.decision
            .epv_extra_pass_min_rem_shot_ds
            .write_canonical_le(out);
        self.decision.epv_pivot_delay_cost.write_canonical_le(out);
        self.decision.epv_play_base_scale.write_canonical_le(out);
        self.decision.epv_play_decay_min.write_canonical_le(out);
        self.decision.epv_role_fit_beta.write_canonical_le(out);
        self.decision.epv_tendency_bias_cap.write_canonical_le(out);
        self.decision.epv_putback.write_canonical_le(out);
        self.decision.epv_opp_transition.write_canonical_le(out);
        self.decision.epv_opp_halfcourt.write_canonical_le(out);
        self.decision.drive_eval_horizon_ds.write_canonical_le(out);
        self.physics
            .pivot_action_duration_ds
            .write_canonical_le(out);
        self.decision
            .follow_play_min_shot_clock_ds
            .write_canonical_le(out);
        self.decision.epv_hold_horizon_ds.write_canonical_le(out);
        self.decision
            .epv_bad_shot_iq_penalty_scale
            .write_canonical_le(out);
        self.decision
            .epv_urgent_shot_clock_ds
            .write_canonical_le(out);
        self.decision
            .epv_urgent_shot_bonus_max
            .write_canonical_le(out);
        self.decision.spacing_field_params.write_canonical_le(out);
        self.decision
            .backdoor_cut_overplay_dist_m
            .write_canonical_le(out);
        self.decision.help_alpha_strong.write_canonical_le(out);
        self.decision.d_pen_norm_speed_m_s.write_canonical_le(out);
        self.decision.b_beat_params.write_canonical_le(out);
        self.decision.d_pen_weights.write_canonical_le(out);
        self.decision.lambda_help_params.write_canonical_le(out);
        self.referee.referee_base_error_rate.write_canonical_le(out);
        self.referee.home_whistle_bias.write_canonical_le(out);
        self.referee.sym_perturbation_sigma.write_canonical_le(out);
        self.coach
            .rotation_p0_stint_lock_live_ticks
            .write_canonical_le(out);
        self.coach
            .rotation_foul_trouble_nba_q1_h1_q3
            .write_canonical_le(out);
        self.coach
            .rotation_foul_trouble_fiba_q1_h1_q3
            .write_canonical_le(out);
        self.coach
            .rotation_foul_unlock_q4_clock_ds
            .write_canonical_le(out);
        self.coach.rotation_sub_out_stamina.write_canonical_le(out);
        self.coach.rotation_sub_in_stamina.write_canonical_le(out);
        self.coach
            .garbage_time_abs_diff_and_clock_ds
            .write_canonical_le(out);
        self.coach
            .intentional_foul_deficit_min_max
            .write_canonical_le(out);
        self.coach
            .intentional_foul_clock_margin_ds
            .write_canonical_le(out);
        self.coach
            .foul_up_three_max_clock_ds
            .write_canonical_le(out);
        if self.tunables_schema_version >= EngineTunables::WIRE_V2 {
            self.physics.locomotion_params.write_canonical_le(out);
            self.physics.contact_params.write_canonical_le(out);
            self.physics.shot_windup_params.write_canonical_le(out);
            self.physics.ball_ground_params.write_canonical_le(out);
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        // Read in frozen wire order (the groups interleave), then assemble.
        let tunables_schema_version = u16::read_canonical_le(reader)?;
        let max_offball_speed_min_max_m_s = <[f64; 2]>::read_canonical_le(reader)?;
        let burst_drain_speed_trigger_u = f64::read_canonical_le(reader)?;
        let burst_drain_speed_offset_u = f64::read_canonical_le(reader)?;
        let burst_drain_speed_coeff = f64::read_canonical_le(reader)?;
        let burst_drain_contact_coeff = f64::read_canonical_le(reader)?;
        let burst_recovery_rate = f64::read_canonical_le(reader)?;
        let stamina_factor_base = f64::read_canonical_le(reader)?;
        let stamina_factor_slope = f64::read_canonical_le(reader)?;
        let cum_stamina_base_drain_per_live_tick = f64::read_canonical_le(reader)?;
        let cum_stamina_burst_load_coeff = f64::read_canonical_le(reader)?;
        let bench_stamina_recovery_per_live_tick = f64::read_canonical_le(reader)?;
        let timeout_stamina_recovery = f64::read_canonical_le(reader)?;
        let period_break_stamina_recovery = f64::read_canonical_le(reader)?;
        let halftime_stamina_recovery = f64::read_canonical_le(reader)?;
        let fatigue_penalty_threshold = f64::read_canonical_le(reader)?;
        let fatigue_penalty_exponent = f64::read_canonical_le(reader)?;
        let rhythm_logit_cap = f64::read_canonical_le(reader)?;
        let timeout_momentum_decay_ratio = f64::read_canonical_le(reader)?;
        let help_reaction_delay_min_max_ds = <[u16; 2]>::read_canonical_le(reader)?;
        let injury_base_prob = f64::read_canonical_le(reader)?;
        let pace_tempo_scale = f64::read_canonical_le(reader)?;
        let transition_push_scale = f64::read_canonical_le(reader)?;
        let shot_zone_bias_3 = <[f64; 3]>::read_canonical_le(reader)?;
        let shot_alpha_zone = f64::read_canonical_le(reader)?;
        let shot_alpha_style = f64::read_canonical_le(reader)?;
        let shot_alpha_range = f64::read_canonical_le(reader)?;
        let shot_alpha_contest = f64::read_canonical_le(reader)?;
        let shot_contest_attr_relief = f64::read_canonical_le(reader)?;
        let shot_alpha_fatigue = f64::read_canonical_le(reader)?;
        let shot_alpha_rhythm = f64::read_canonical_le(reader)?;
        let bank_make_max_prob = f64::read_canonical_le(reader)?;
        let swish_base = f64::read_canonical_le(reader)?;
        let swish_contest_slope = f64::read_canonical_le(reader)?;
        let swish_zone_attr_coeff = f64::read_canonical_le(reader)?;
        let swish_prob_min_max = <[f64; 2]>::read_canonical_le(reader)?;
        let airball_base = f64::read_canonical_le(reader)?;
        let airball_contest_coeff = f64::read_canonical_le(reader)?;
        let airball_range_coeff = f64::read_canonical_le(reader)?;
        let airball_attr_relief_coeff = f64::read_canonical_le(reader)?;
        let airball_prob_min_max = <[f64; 2]>::read_canonical_le(reader)?;
        let backboard_only_miss_max_prob = f64::read_canonical_le(reader)?;
        let bank_miss_max_prob = f64::read_canonical_le(reader)?;
        let rebound_sigma_m = f64::read_canonical_le(reader)?;
        let boxout_disadvantage_factor = f64::read_canonical_le(reader)?;
        let rebound_attr_weights = <[f64; 4]>::read_canonical_le(reader)?;
        let rebound_fatigue_penalty_coeff = f64::read_canonical_le(reader)?;
        let rebound_tip_continue_prob = f64::read_canonical_le(reader)?;
        let shooting_foul_contact_base = f64::read_canonical_le(reader)?;
        let reach_foul_contact_base = f64::read_canonical_le(reader)?;
        let charge_block_contact_scale = f64::read_canonical_le(reader)?;
        let pass_speed_min_max = <[f64; 2]>::read_canonical_le(reader)?;
        let pass_intercept_cone_rad = f64::read_canonical_le(reader)?;
        let steal_hazard_base = f64::read_canonical_le(reader)?;
        let gathered_steal_hazard_mult = f64::read_canonical_le(reader)?;
        let hustle_loose_ball_scale = f64::read_canonical_le(reader)?;
        let decision_softmax_temp_base = f64::read_canonical_le(reader)?;
        let shot_release_duration_ds = u16::read_canonical_le(reader)?;
        let wp_avg_poss_ds = f64::read_canonical_le(reader)?;
        let wp_first_poss_ev = f64::read_canonical_le(reader)?;
        let wp_first_poss_var = f64::read_canonical_le(reader)?;
        let wp_pair_variance = f64::read_canonical_le(reader)?;
        let wp_floor_var = f64::read_canonical_le(reader)?;
        let wp_alpha_first_03s_scale = f64::read_canonical_le(reader)?;
        let wp_alpha_first_03s_max_abs_diff = u8::read_canonical_le(reader)?;
        let wp_alpha_first_ramp_ds_and_floor = <[f64; 2]>::read_canonical_le(reader)?;
        let wp_kill_var_ramp_ds_and_floor = <[f64; 2]>::read_canonical_le(reader)?;
        let wp_prune_delta = f64::read_canonical_le(reader)?;
        let wp_mode_max_game_clock_ds = u16::read_canonical_le(reader)?;
        let wp_mode_max_abs_score_diff = u8::read_canonical_le(reader)?;
        let wp_argmax_clock_threshold_ds = u16::read_canonical_le(reader)?;
        let hold_min_shot_clock_ds = u16::read_canonical_le(reader)?;
        let hold_eval_horizon_ds = u16::read_canonical_le(reader)?;
        let hold_reeval_interval_ds = u16::read_canonical_le(reader)?;
        let epv_halfcourt_base = f64::read_canonical_le(reader)?;
        let epv_hold_clock_params = <[f64; 3]>::read_canonical_le(reader)?;
        let epv_gamma_extra = f64::read_canonical_le(reader)?;
        let epv_extra_pass_min_rem_shot_ds = u16::read_canonical_le(reader)?;
        let epv_pivot_delay_cost = f64::read_canonical_le(reader)?;
        let epv_play_base_scale = f64::read_canonical_le(reader)?;
        let epv_play_decay_min = f64::read_canonical_le(reader)?;
        let epv_role_fit_beta = f64::read_canonical_le(reader)?;
        let epv_tendency_bias_cap = f64::read_canonical_le(reader)?;
        let epv_putback = f64::read_canonical_le(reader)?;
        let epv_opp_transition = f64::read_canonical_le(reader)?;
        let epv_opp_halfcourt = f64::read_canonical_le(reader)?;
        let drive_eval_horizon_ds = u16::read_canonical_le(reader)?;
        let pivot_action_duration_ds = u16::read_canonical_le(reader)?;
        let follow_play_min_shot_clock_ds = u16::read_canonical_le(reader)?;
        let epv_hold_horizon_ds = u16::read_canonical_le(reader)?;
        let epv_bad_shot_iq_penalty_scale = f64::read_canonical_le(reader)?;
        let epv_urgent_shot_clock_ds = u16::read_canonical_le(reader)?;
        let epv_urgent_shot_bonus_max = f64::read_canonical_le(reader)?;
        let spacing_field_params = <[f64; 5]>::read_canonical_le(reader)?;
        let backdoor_cut_overplay_dist_m = f64::read_canonical_le(reader)?;
        let help_alpha_strong = f64::read_canonical_le(reader)?;
        let d_pen_norm_speed_m_s = f64::read_canonical_le(reader)?;
        let b_beat_params = <[f64; 4]>::read_canonical_le(reader)?;
        let d_pen_weights = <[f64; 7]>::read_canonical_le(reader)?;
        let lambda_help_params = <[f64; 8]>::read_canonical_le(reader)?;
        let referee_base_error_rate = f64::read_canonical_le(reader)?;
        let home_whistle_bias = f64::read_canonical_le(reader)?;
        let sym_perturbation_sigma = f64::read_canonical_le(reader)?;
        let rotation_p0_stint_lock_live_ticks = u16::read_canonical_le(reader)?;
        let rotation_foul_trouble_nba_q1_h1_q3 = <[u8; 3]>::read_canonical_le(reader)?;
        let rotation_foul_trouble_fiba_q1_h1_q3 = <[u8; 3]>::read_canonical_le(reader)?;
        let rotation_foul_unlock_q4_clock_ds = u16::read_canonical_le(reader)?;
        let rotation_sub_out_stamina = f64::read_canonical_le(reader)?;
        let rotation_sub_in_stamina = f64::read_canonical_le(reader)?;
        let garbage_time_abs_diff_and_clock_ds = <[u16; 2]>::read_canonical_le(reader)?;
        let intentional_foul_deficit_min_max = <[u8; 2]>::read_canonical_le(reader)?;
        let intentional_foul_clock_margin_ds = u16::read_canonical_le(reader)?;
        let foul_up_three_max_clock_ds = u16::read_canonical_le(reader)?;
        let mut t = Self {
            tunables_schema_version,
            physics: PhysicsTunables {
                max_offball_speed_min_max_m_s,
                help_reaction_delay_min_max_ds,
                pass_speed_min_max,
                pass_intercept_cone_rad,
                shot_release_duration_ds,
                pivot_action_duration_ds,
                locomotion_params: default_locomotion_params(),
                contact_params: default_contact_params(),
                shot_windup_params: default_shot_windup_params(),
                ball_ground_params: default_ball_ground_params(),
            },
            stamina: StaminaTunables {
                burst_drain_speed_trigger_u,
                burst_drain_speed_offset_u,
                burst_drain_speed_coeff,
                burst_drain_contact_coeff,
                burst_recovery_rate,
                stamina_factor_base,
                stamina_factor_slope,
                cum_stamina_base_drain_per_live_tick,
                cum_stamina_burst_load_coeff,
                bench_stamina_recovery_per_live_tick,
                timeout_stamina_recovery,
                period_break_stamina_recovery,
                halftime_stamina_recovery,
                fatigue_penalty_threshold,
                fatigue_penalty_exponent,
                injury_base_prob,
            },
            resolution: ResolutionTunables {
                rhythm_logit_cap,
                timeout_momentum_decay_ratio,
                shot_zone_bias_3,
                shot_alpha_zone,
                shot_alpha_style,
                shot_alpha_range,
                shot_alpha_contest,
                shot_contest_attr_relief,
                shot_alpha_fatigue,
                shot_alpha_rhythm,
                bank_make_max_prob,
                swish_base,
                swish_contest_slope,
                swish_zone_attr_coeff,
                swish_prob_min_max,
                airball_base,
                airball_contest_coeff,
                airball_range_coeff,
                airball_attr_relief_coeff,
                airball_prob_min_max,
                backboard_only_miss_max_prob,
                bank_miss_max_prob,
                rebound_sigma_m,
                boxout_disadvantage_factor,
                rebound_attr_weights,
                rebound_fatigue_penalty_coeff,
                rebound_tip_continue_prob,
                steal_hazard_base,
                gathered_steal_hazard_mult,
                hustle_loose_ball_scale,
            },
            referee: RefereeTunables {
                shooting_foul_contact_base,
                reach_foul_contact_base,
                charge_block_contact_scale,
                referee_base_error_rate,
                home_whistle_bias,
                sym_perturbation_sigma,
            },
            decision: DecisionPrefs {
                pace_tempo_scale,
                transition_push_scale,
                decision_softmax_temp_base,
                wp_avg_poss_ds,
                wp_first_poss_ev,
                wp_first_poss_var,
                wp_pair_variance,
                wp_floor_var,
                wp_alpha_first_03s_scale,
                wp_alpha_first_03s_max_abs_diff,
                wp_alpha_first_ramp_ds_and_floor,
                wp_kill_var_ramp_ds_and_floor,
                wp_prune_delta,
                wp_mode_max_game_clock_ds,
                wp_mode_max_abs_score_diff,
                wp_argmax_clock_threshold_ds,
                hold_min_shot_clock_ds,
                hold_eval_horizon_ds,
                hold_reeval_interval_ds,
                epv_halfcourt_base,
                epv_hold_clock_params,
                epv_gamma_extra,
                epv_extra_pass_min_rem_shot_ds,
                epv_pivot_delay_cost,
                epv_play_base_scale,
                epv_play_decay_min,
                epv_role_fit_beta,
                epv_tendency_bias_cap,
                epv_putback,
                epv_opp_transition,
                epv_opp_halfcourt,
                drive_eval_horizon_ds,
                follow_play_min_shot_clock_ds,
                epv_hold_horizon_ds,
                epv_bad_shot_iq_penalty_scale,
                epv_urgent_shot_clock_ds,
                epv_urgent_shot_bonus_max,
                spacing_field_params,
                backdoor_cut_overplay_dist_m,
                help_alpha_strong,
                d_pen_norm_speed_m_s,
                b_beat_params,
                d_pen_weights,
                lambda_help_params,
            },
            coach: CoachPrefs {
                rotation_p0_stint_lock_live_ticks,
                rotation_foul_trouble_nba_q1_h1_q3,
                rotation_foul_trouble_fiba_q1_h1_q3,
                rotation_foul_unlock_q4_clock_ds,
                rotation_sub_out_stamina,
                rotation_sub_in_stamina,
                garbage_time_abs_diff_and_clock_ds,
                intentional_foul_deficit_min_max,
                intentional_foul_clock_margin_ds,
                foul_up_three_max_clock_ds,
            },
        };
        if tunables_schema_version >= EngineTunables::WIRE_V2 {
            t.physics.locomotion_params = <[f64; 6]>::read_canonical_le(reader)?;
            t.physics.contact_params = <[f64; 6]>::read_canonical_le(reader)?;
            t.physics.shot_windup_params = <[f64; 5]>::read_canonical_le(reader)?;
            t.physics.ball_ground_params = <[f64; 3]>::read_canonical_le(reader)?;
        }
        Ok(t)
    }
}
