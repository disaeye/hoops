//! Engine tunables as a domain type (`PIM`), grouped by ownership.
//!
//! The grouping mirrors the ownership table in `docs/ARCHITECTURE.md#配置所有权`:
//! physics/execution limits, the stamina model, the shot/rebound/steal resolution
//! model, referee tendencies, default-strategy preferences and rotation/coach
//! preferences. The canonical wire layout (field order, V1/V2 revisions) is owned
//! by the codec in `wire_schema_v1::tunables` and is *not* tied to this grouping.
//!
//! `#[serde(flatten)]` keeps the TOML/JSON shape flat, so `configs/tunables/*.toml`
//! and every serde consumer see the same 117 keys as before the split.
use serde::{Deserialize, Serialize};

/// Frozen 117-field / 173-scalar tunables record (§2.4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineTunables {
    pub tunables_schema_version: u16,
    /// Entity motion, ball flight, contact and execution timing limits.
    #[serde(flatten)]
    pub physics: PhysicsTunables,
    /// Load, recovery, fatigue and injury model.
    #[serde(flatten)]
    pub stamina: StaminaTunables,
    /// Shot, rebound, steal and rhythm/momentum resolution model.
    #[serde(flatten)]
    pub resolution: ResolutionTunables,
    /// Whistle tendencies. Rule eligibility itself lives in `RuleSet`.
    #[serde(flatten)]
    pub referee: RefereeTunables,
    /// Default-strategy valuation, cadence and choice weights. Team assets
    /// (`teams/*.toml`, playbooks, policies) override or refine these.
    #[serde(flatten)]
    pub decision: DecisionPrefs,
    /// Rotation and in-game coach policy thresholds.
    #[serde(flatten)]
    pub coach: CoachPrefs,
}

impl EngineTunables {
    pub const FIELD_COUNT: usize = 117;
    pub const SCALAR_COUNT: usize = 173;
    /// Canonical wire revision that carries the four physics parameter arrays.
    ///
    /// Revision 1 predates those arrays: its canonical payload ends after
    /// `coach.foul_up_three_max_clock_ds`, and revision 1 payloads are read back
    /// with the documented default arrays so pre-existing archives stay loadable.
    pub const WIRE_V2: u16 = 2;

    /// Upgrade a legacy (revision 1) tunables record to the current wire revision.
    pub fn upgrade_wire_version(&mut self) {
        if self.tunables_schema_version < Self::WIRE_V2 {
            self.tunables_schema_version = Self::WIRE_V2;
        }
    }

    /// Whether the V2 physics controls remain within bounded, physically meaningful
    /// ranges required by the deterministic 10 Hz movement and projectile solvers.
    pub fn physics_parameters_are_safe(&self) -> bool {
        self.physics.is_safe()
    }
}

/// Entity motion, ball flight, contact and execution timing limits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PhysicsTunables {
    pub max_offball_speed_min_max_m_s: [f64; 2],
    /// Defensive help reaction latency window.
    pub help_reaction_delay_min_max_ds: [u16; 2],
    pub pass_speed_min_max: [f64; 2],
    pub pass_intercept_cone_rad: f64,
    pub shot_release_duration_ds: u16,
    /// Compatibility field: no engine consumer reads this.
    pub pivot_action_duration_ds: u16,
    /// 运动学各向异性：[横移速度比, 后退速度比, 横移加速度比, 后退加速度比, 朝向角速度 rad/s, 恢复期转向惩罚]
    #[serde(default = "default_locomotion_params")]
    pub locomotion_params: [f64; 6],
    /// 接触力学：[恢复拍数上限, 肩部交互展宽上限 m, 卡位扇区半角 rad, 背打锚定 inv_mass 比, 骑髋截断拍数, 每拍背打推力 m/s]
    #[serde(default = "default_contact_params")]
    pub contact_params: [f64; 6],
    /// 投篮前摇：[上篮前摇拍数, 扣篮前摇拍数, 假动作拍数, 防守起跳距离 m, 合球惯性减速度 m/s²]
    #[serde(default = "default_shot_windup_params")]
    pub shot_windup_params: [f64; 5],
    /// 球地面参数：[法向恢复系数, 切向保留比, 滚动减速度 m/s²]
    #[serde(default = "default_ball_ground_params")]
    pub ball_ground_params: [f64; 3],
}

impl PhysicsTunables {
    /// Whether the V2 physics controls remain within bounded, physically meaningful
    /// ranges required by the deterministic 10 Hz movement and projectile solvers.
    pub fn is_safe(&self) -> bool {
        let in_range =
            |value: f64, min: f64, max: f64| value.is_finite() && (min..=max).contains(&value);
        let integer_in_range =
            |value: f64, min: f64, max: f64| in_range(value, min, max) && value.fract() == 0.0;
        let locomotion = self.locomotion_params;
        let contact = self.contact_params;
        let windup = self.shot_windup_params;
        let ground = self.ball_ground_params;

        in_range(locomotion[0], 0.1, 1.5)
            && in_range(locomotion[1], 0.1, 1.5)
            && in_range(locomotion[2], 0.1, 2.0)
            && in_range(locomotion[3], 0.1, 2.0)
            && in_range(locomotion[4], 0.1, 12.0)
            && in_range(locomotion[5], 0.0, 1.0)
            && integer_in_range(contact[0], 0.0, 10.0)
            && in_range(contact[1], 0.0, 0.75)
            && in_range(contact[2], 0.0, core::f64::consts::PI)
            && in_range(contact[3], 0.0, 1.0)
            && integer_in_range(contact[4], 0.0, 20.0)
            && in_range(contact[5], 0.0, 2.0)
            && integer_in_range(windup[0], 0.0, 20.0)
            && integer_in_range(windup[1], 0.0, 20.0)
            && integer_in_range(windup[2], 0.0, 20.0)
            && in_range(windup[3], 0.0, 3.5)
            && in_range(windup[4], 0.0, 20.0)
            && in_range(ground[0], 0.0, 1.0)
            && in_range(ground[1], 0.0, 1.0)
            && in_range(ground[2], 0.0, 20.0)
    }
}

/// Load, recovery, fatigue and injury model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaminaTunables {
    pub burst_drain_speed_trigger_u: f64,
    pub burst_drain_speed_offset_u: f64,
    pub burst_drain_speed_coeff: f64,
    pub burst_drain_contact_coeff: f64,
    pub burst_recovery_rate: f64,
    pub stamina_factor_base: f64,
    pub stamina_factor_slope: f64,
    pub cum_stamina_base_drain_per_live_tick: f64,
    pub cum_stamina_burst_load_coeff: f64,
    pub bench_stamina_recovery_per_live_tick: f64,
    pub timeout_stamina_recovery: f64,
    pub period_break_stamina_recovery: f64,
    pub halftime_stamina_recovery: f64,
    pub fatigue_penalty_threshold: f64,
    pub fatigue_penalty_exponent: f64,
    pub injury_base_prob: f64,
}

/// Shot, rebound, steal and rhythm/momentum resolution model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResolutionTunables {
    pub rhythm_logit_cap: f64,
    pub timeout_momentum_decay_ratio: f64,
    pub shot_zone_bias_3: [f64; 3],
    pub shot_alpha_zone: f64,
    pub shot_alpha_style: f64,
    pub shot_alpha_range: f64,
    pub shot_alpha_contest: f64,
    pub shot_contest_attr_relief: f64,
    pub shot_alpha_fatigue: f64,
    pub shot_alpha_rhythm: f64,
    pub bank_make_max_prob: f64,
    pub swish_base: f64,
    pub swish_contest_slope: f64,
    pub swish_zone_attr_coeff: f64,
    pub swish_prob_min_max: [f64; 2],
    pub airball_base: f64,
    pub airball_contest_coeff: f64,
    pub airball_range_coeff: f64,
    pub airball_attr_relief_coeff: f64,
    pub airball_prob_min_max: [f64; 2],
    pub backboard_only_miss_max_prob: f64,
    pub bank_miss_max_prob: f64,
    pub rebound_sigma_m: f64,
    pub boxout_disadvantage_factor: f64,
    pub rebound_attr_weights: [f64; 4],
    pub rebound_fatigue_penalty_coeff: f64,
    pub rebound_tip_continue_prob: f64,
    pub steal_hazard_base: f64,
    pub gathered_steal_hazard_mult: f64,
    pub hustle_loose_ball_scale: f64,
}

/// Whistle tendencies. Rule eligibility itself lives in `RuleSet`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RefereeTunables {
    pub shooting_foul_contact_base: f64,
    pub reach_foul_contact_base: f64,
    pub charge_block_contact_scale: f64,
    pub referee_base_error_rate: f64,
    pub home_whistle_bias: f64,
    /// Compatibility field: no engine consumer reads this.
    pub sym_perturbation_sigma: f64,
}

/// Default-strategy valuation, cadence and choice weights. Team assets
/// (`teams/*.toml`, playbooks, policies) override or refine these.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DecisionPrefs {
    pub pace_tempo_scale: f64,
    /// Compatibility field: the engine reads `TeamTactics::transition_push`
    /// instead; this only keeps old configs and archives loadable.
    pub transition_push_scale: f64,
    pub decision_softmax_temp_base: f64,
    pub wp_avg_poss_ds: f64,
    pub wp_first_poss_ev: f64,
    pub wp_first_poss_var: f64,
    pub wp_pair_variance: f64,
    pub wp_floor_var: f64,
    pub wp_alpha_first_03s_scale: f64,
    pub wp_alpha_first_03s_max_abs_diff: u8,
    pub wp_alpha_first_ramp_ds_and_floor: [f64; 2],
    pub wp_kill_var_ramp_ds_and_floor: [f64; 2],
    pub wp_prune_delta: f64,
    pub wp_mode_max_game_clock_ds: u16,
    pub wp_mode_max_abs_score_diff: u8,
    pub wp_argmax_clock_threshold_ds: u16,
    pub hold_min_shot_clock_ds: u16,
    pub hold_eval_horizon_ds: u16,
    pub hold_reeval_interval_ds: u16,
    pub epv_halfcourt_base: f64,
    pub epv_hold_clock_params: [f64; 3],
    pub epv_gamma_extra: f64,
    pub epv_extra_pass_min_rem_shot_ds: u16,
    pub epv_pivot_delay_cost: f64,
    pub epv_play_base_scale: f64,
    pub epv_play_decay_min: f64,
    pub epv_role_fit_beta: f64,
    pub epv_tendency_bias_cap: f64,
    pub epv_putback: f64,
    pub epv_opp_transition: f64,
    pub epv_opp_halfcourt: f64,
    pub drive_eval_horizon_ds: u16,
    pub follow_play_min_shot_clock_ds: u16,
    pub epv_hold_horizon_ds: u16,
    pub epv_bad_shot_iq_penalty_scale: f64,
    pub epv_urgent_shot_clock_ds: u16,
    pub epv_urgent_shot_bonus_max: f64,
    pub spacing_field_params: [f64; 5],
    pub backdoor_cut_overplay_dist_m: f64,
    pub help_alpha_strong: f64,
    pub d_pen_norm_speed_m_s: f64,
    pub b_beat_params: [f64; 4],
    pub d_pen_weights: [f64; 7],
    pub lambda_help_params: [f64; 8],
}

/// Rotation and in-game coach policy thresholds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoachPrefs {
    pub rotation_p0_stint_lock_live_ticks: u16,
    pub rotation_foul_trouble_nba_q1_h1_q3: [u8; 3],
    pub rotation_foul_trouble_fiba_q1_h1_q3: [u8; 3],
    pub rotation_foul_unlock_q4_clock_ds: u16,
    pub rotation_sub_out_stamina: f64,
    pub rotation_sub_in_stamina: f64,
    pub garbage_time_abs_diff_and_clock_ds: [u16; 2],
    pub intentional_foul_deficit_min_max: [u8; 2],
    pub intentional_foul_clock_margin_ds: u16,
    pub foul_up_three_max_clock_ds: u16,
}

/// Default locomotion anisotropy (revision 1 payloads carry no arrays).
pub fn default_locomotion_params() -> [f64; 6] {
    crate::world_physics::LOCOMOTION_PARAMS
}

/// Default contact mechanics (revision 1 payloads carry no arrays).
pub fn default_contact_params() -> [f64; 6] {
    crate::world_physics::CONTACT_PARAMS
}

/// Default shot wind-up timing (revision 1 payloads carry no arrays).
pub fn default_shot_windup_params() -> [f64; 5] {
    crate::world_physics::SHOT_WINDUP_PARAMS
}

/// Default ball ground response (revision 1 payloads carry no arrays).
pub fn default_ball_ground_params() -> [f64; 3] {
    crate::world_physics::BALL_GROUND_PARAMS
}

impl PhysicsTunables {
    /// Frozen real-world physics SSOT values (never tuned during G3 calibration).
    pub fn frozen() -> Self {
        Self {
            max_offball_speed_min_max_m_s: crate::world_physics::MAX_OFFBALL_SPEED_MIN_MAX_M_S,
            help_reaction_delay_min_max_ds: crate::world_physics::HELP_REACTION_DELAY_MIN_MAX_DS,
            pass_speed_min_max: crate::world_physics::PASS_SPEED_MIN_MAX,
            pass_intercept_cone_rad: crate::world_physics::PASS_INTERCEPT_CONE_RAD,
            shot_release_duration_ds: crate::world_physics::SHOT_RELEASE_DURATION_DS,
            pivot_action_duration_ds: crate::world_physics::PIVOT_ACTION_DURATION_DS,
            locomotion_params: default_locomotion_params(),
            contact_params: default_contact_params(),
            shot_windup_params: default_shot_windup_params(),
            ball_ground_params: default_ball_ground_params(),
        }
    }
}

impl Default for PhysicsTunables {
    fn default() -> Self {
        Self::frozen()
    }
}

impl Default for StaminaTunables {
    fn default() -> Self {
        Self {
            burst_drain_speed_trigger_u: 0.72,
            burst_drain_speed_offset_u: 0.55,
            burst_drain_speed_coeff: 1.6,
            burst_drain_contact_coeff: 0.9,
            burst_recovery_rate: 1.25,
            stamina_factor_base: 1.25,
            stamina_factor_slope: 0.45,
            cum_stamina_base_drain_per_live_tick: 0.0052,
            cum_stamina_burst_load_coeff: 0.0070,
            bench_stamina_recovery_per_live_tick: 0.0140,
            timeout_stamina_recovery: 3.5,
            period_break_stamina_recovery: 8.0,
            halftime_stamina_recovery: 22.0,
            fatigue_penalty_threshold: 75.0,
            fatigue_penalty_exponent: 1.45,
            injury_base_prob: 0.0005,
        }
    }
}

impl Default for ResolutionTunables {
    fn default() -> Self {
        Self {
            rhythm_logit_cap: 0.18,
            timeout_momentum_decay_ratio: 0.60,
            shot_zone_bias_3: [0.55, -0.30, -0.52],
            shot_alpha_zone: 0.42,
            shot_alpha_style: 0.22,
            shot_alpha_range: 0.28,
            shot_alpha_contest: 1.15,
            shot_contest_attr_relief: 0.35,
            shot_alpha_fatigue: 0.45,
            shot_alpha_rhythm: 0.25,
            bank_make_max_prob: 0.45,
            swish_base: 0.72,
            swish_contest_slope: 0.38,
            swish_zone_attr_coeff: 0.12,
            swish_prob_min_max: [0.18, 0.85],
            airball_base: 0.002,
            airball_contest_coeff: 0.095,
            airball_range_coeff: 0.025,
            airball_attr_relief_coeff: 0.002,
            airball_prob_min_max: [0.001, 0.22],
            backboard_only_miss_max_prob: 0.06,
            bank_miss_max_prob: 0.35,
            rebound_sigma_m: 1.85,
            boxout_disadvantage_factor: 0.35,
            rebound_attr_weights: [0.05, 0.45, 0.30, 0.25],
            rebound_fatigue_penalty_coeff: 0.35,
            rebound_tip_continue_prob: 0.20,
            steal_hazard_base: 0.012,
            gathered_steal_hazard_mult: 1.8,
            hustle_loose_ball_scale: 1.0,
        }
    }
}

impl Default for RefereeTunables {
    fn default() -> Self {
        Self {
            shooting_foul_contact_base: 0.11,
            reach_foul_contact_base: 0.035,
            charge_block_contact_scale: 0.14,
            referee_base_error_rate: 0.08,
            home_whistle_bias: 0.0,
            sym_perturbation_sigma: 0.002,
        }
    }
}

impl Default for DecisionPrefs {
    fn default() -> Self {
        Self {
            pace_tempo_scale: 1.0,
            transition_push_scale: 1.0,
            decision_softmax_temp_base: 0.14,
            wp_avg_poss_ds: 140.0,
            wp_first_poss_ev: 1.08,
            wp_first_poss_var: 1.18,
            wp_pair_variance: 2.76,
            wp_floor_var: 0.20,
            wp_alpha_first_03s_scale: 0.25,
            wp_alpha_first_03s_max_abs_diff: 4,
            wp_alpha_first_ramp_ds_and_floor: [20.0, 0.35],
            wp_kill_var_ramp_ds_and_floor: [180.0, 0.25],
            wp_prune_delta: 0.05,
            wp_mode_max_game_clock_ds: 1200,
            wp_mode_max_abs_score_diff: 8,
            wp_argmax_clock_threshold_ds: 240,
            hold_min_shot_clock_ds: 15,
            hold_eval_horizon_ds: 20,
            hold_reeval_interval_ds: 5,
            epv_halfcourt_base: 0.96,
            epv_hold_clock_params: [20.0, 160.0, 0.25],
            epv_gamma_extra: 0.92,
            epv_extra_pass_min_rem_shot_ds: 12,
            epv_pivot_delay_cost: 0.04,
            epv_play_base_scale: 1.00,
            epv_play_decay_min: 0.30,
            epv_role_fit_beta: 0.08,
            epv_tendency_bias_cap: 0.12,
            epv_putback: 1.08,
            epv_opp_transition: 1.22,
            epv_opp_halfcourt: 0.96,
            drive_eval_horizon_ds: 8,
            follow_play_min_shot_clock_ds: 50,
            epv_hold_horizon_ds: 5,
            epv_bad_shot_iq_penalty_scale: 0.15,
            epv_urgent_shot_clock_ds: 40,
            epv_urgent_shot_bonus_max: 0.18,
            spacing_field_params: [0.35, 3.2, 1.00, 0.45, 0.40],
            backdoor_cut_overplay_dist_m: 1.8,
            help_alpha_strong: 0.35,
            d_pen_norm_speed_m_s: 5.5,
            b_beat_params: [0.20, 0.60, 0.45, 0.75],
            d_pen_weights: [0.55, 0.25, 0.30, 0.70, 0.20, 0.50, 0.50],
            lambda_help_params: [0.20, 0.75, 0.35, 0.65, 1.25, 0.65, 0.15, 0.85],
        }
    }
}

impl Default for CoachPrefs {
    fn default() -> Self {
        Self {
            rotation_p0_stint_lock_live_ticks: 1200,
            rotation_foul_trouble_nba_q1_h1_q3: [2, 3, 4],
            rotation_foul_trouble_fiba_q1_h1_q3: [255, 3, 4],
            rotation_foul_unlock_q4_clock_ds: 3600,
            rotation_sub_out_stamina: 62.0,
            rotation_sub_in_stamina: 84.0,
            garbage_time_abs_diff_and_clock_ds: [22, 3600],
            intentional_foul_deficit_min_max: [1, 8],
            intentional_foul_clock_margin_ds: 40,
            foul_up_three_max_clock_ds: 60,
        }
    }
}

impl Default for EngineTunables {
    fn default() -> Self {
        Self {
            tunables_schema_version: EngineTunables::WIRE_V2,
            physics: PhysicsTunables::default(),
            stamina: StaminaTunables::default(),
            resolution: ResolutionTunables::default(),
            referee: RefereeTunables::default(),
            decision: DecisionPrefs::default(),
            coach: CoachPrefs::default(),
        }
    }
}
